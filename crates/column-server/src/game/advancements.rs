//! Достижения игрока (`PlayerAdvancements`): засчитанные критерии, награды, то, что из дерева
//! видит клиент, и файл `players/advancements/<uuid>.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use serde_json::{Map, Value, json};

use super::containers::add_to_inventory;
use super::travel::block_of;
use super::*;
use crate::access::{format_date, parse_date};
use crate::advancements::{Advancement, Advancements, Event, Spot, Trigger};
use crate::items::Stack;

/// Что игрок набрал и что об этом знает клиент.
#[derive(Default)]
pub(super) struct Progress {
    /// Достижение -> когда засчитан каждый его критерий, миллисекунды эпохи.
    got: BTreeMap<usize, Vec<Option<i64>>>,
    /// Достижения, которые клиент сейчас видит.
    visible: BTreeSet<usize>,
    /// Корни деревьев, видимость которых надо пересчитать.
    roots: BTreeSet<usize>,
    /// Достижения, чей прогресс надо дослать.
    changed: BTreeSet<usize>,
    /// Первый пакет уже ушел, дальше только изменения.
    sent: bool,
    /// Предметы инвентаря при прошлой проверке: номер и количество по ячейкам.
    carried: Vec<(i32, i32)>,
    /// Открытая вкладка.
    tab: Option<usize>,
    /// Измерение при прошлой проверке, пока игрок жив.
    dimension: Option<&'static str>,
}

/// Что решает достижение о видимости себя и ближних потомков.
#[derive(Clone, Copy, PartialEq)]
enum Sight {
    Show,
    Hide,
    Keep,
}

impl Progress {
    pub(super) fn done(&self, all: &Advancements, at: usize) -> bool {
        let Some(got) = self.got.get(&at) else {
            return false;
        };
        let requirements = &all.list[at].requirements;
        !requirements.is_empty()
            && requirements
                .iter()
                .all(|group| group.iter().any(|&c| got[c].is_some()))
    }

    fn has(&self, (at, criterion): Spot) -> bool {
        let got = self.got.get(&at);
        got.is_some_and(|got| got[criterion].is_some())
    }

    fn set(&mut self, all: &Advancements, (at, criterion): Spot, value: Option<i64>) {
        let size = all.list[at].criteria.len();
        let got = self.got.entry(at).or_insert_with(|| vec![None; size]);
        got[criterion] = value;
    }

    /// Обходит дерево и отмечает, что из него видно (`AdvancementVisibilityEvaluator`):
    /// полученное с потомками и все в двух шагах ниже полученного.
    fn look(
        &self,
        all: &Advancements,
        at: usize,
        above: &mut Vec<Sight>,
        out: &mut Vec<(usize, bool)>,
    ) -> bool {
        let done = self.done(all, at);
        above.push(match &all.list[at].display {
            None => Sight::Hide,
            Some(_) if done => Sight::Show,
            Some(display) if display.hidden => Sight::Hide,
            Some(_) => Sight::Keep,
        });
        let mut below = done;
        for &child in &all.list[at].children {
            below |= self.look(all, child, above, out);
        }
        let near = above.iter().rev().take(3).find(|r| **r != Sight::Keep);
        out.push((at, below || near == Some(&Sight::Show)));
        above.pop();
        below
    }

    /// Пакет с тем, что изменилось с прошлого раза; `show` разрешает всплывающие окошки.
    fn flush(&mut self, all: &Advancements, show: bool) -> Option<Vec<u8>> {
        let first = !self.sent;
        if !first && self.roots.is_empty() && self.changed.is_empty() {
            return None;
        }
        self.sent = true;
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for root in std::mem::take(&mut self.roots) {
            let mut seen = Vec::new();
            let mut above = vec![Sight::Keep, Sight::Keep];
            self.look(all, root, &mut above, &mut seen);
            for (at, visible) in seen {
                if visible && self.visible.insert(at) {
                    let advancement = &all.list[at];
                    let parent = advancement.parent.map(|p| all.list[p].name.as_str());
                    let mut w = column_protocol::wire::Writer::new();
                    advancement.write(&mut w, parent);
                    added.push(w.into_vec());
                    if self.got.contains_key(&at) {
                        self.changed.insert(at);
                    }
                } else if !visible && self.visible.remove(&at) {
                    removed.push(all.list[at].name.as_str());
                }
            }
        }
        let progress: Vec<play::Progress> = std::mem::take(&mut self.changed)
            .into_iter()
            .filter(|at| self.visible.contains(at))
            .map(|at| {
                let advancement = &all.list[at];
                let got = self.got.get(&at);
                let criteria = advancement.criteria.iter().enumerate();
                let criteria = criteria
                    .map(|(c, criterion)| (criterion.name.as_str(), got.and_then(|g| g[c])))
                    .collect();
                (advancement.name.as_str(), criteria)
            })
            .collect();
        if added.is_empty() && removed.is_empty() && progress.is_empty() {
            return None;
        }
        let packet = play::update_advancements(first, &added, &removed, &progress, show);
        Some(packet)
    }

    /// Читает файл прогресса; незнакомые достижения и критерии пропускаются.
    fn read(&mut self, all: &Advancements, text: &str) -> Result<(), String> {
        let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for (name, entry) in root.as_object().ok_or("в файле не объект")? {
            let Some(&at) = all.by_name.get(name) else {
                continue;
            };
            let Some(criteria) = entry["criteria"].as_object() else {
                continue;
            };
            for (criterion, date) in criteria {
                let mut names = all.list[at].criteria.iter();
                let found = names.position(|c| &c.name == criterion);
                let time = date.as_str().and_then(parse_date);
                if let (Some(c), Some(time)) = (found, time) {
                    self.set(all, (at, c), Some(time * 1000));
                }
            }
            if self.got.contains_key(&at) {
                self.roots.insert(all.root_of(at));
            }
        }
        Ok(())
    }

    fn write(&self, all: &Advancements) -> String {
        let mut root = Map::new();
        for (&at, got) in &self.got {
            let advancement = &all.list[at];
            let criteria: Map<String, Value> = advancement
                .criteria
                .iter()
                .zip(got)
                .filter_map(|(c, time)| {
                    let date = format_date(time.as_ref()? / 1000);
                    Some((c.name.clone(), Value::String(date)))
                })
                .collect();
            if !criteria.is_empty() {
                let done = self.done(all, at);
                let entry = json!({ "criteria": criteria, "done": done });
                root.insert(advancement.name.clone(), entry);
            }
        }
        root.insert("DataVersion".into(), column_storage::DATA_VERSION.into());
        serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default()
    }
}

/// Название в квадратных скобках с описанием в подсказке (`Advancement.name`); без значка
/// это само имя.
pub(super) fn advancement_name(advancement: &Advancement) -> Text {
    let Some(display) = &advancement.display else {
        return Text::literal(advancement.name.clone());
    };
    let color = display.frame.color();
    let title = Text::raw(display.title.clone());
    let hint = title
        .clone()
        .colored(color)
        .append(Text::literal("\n"))
        .append(Text::raw(display.description.clone()));
    Text::translate("chat.square_brackets", vec![title.hinted(hint)]).colored(color)
}

fn now_millis() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl Game<'_> {
    /// Поднимает прогресс вошедшего из файла мира.
    pub(super) fn load_advancements(&mut self, id: u64) {
        let shared = self.shared;
        let (Some(saved), Some(player)) = (self.saved, self.players.get_mut(&id)) else {
            return;
        };
        let read = saved
            .dir
            .advancements(player.uuid)
            .and_then(|text| match text {
                Some(text) => player.advances.read(&shared.advancements, &text),
                None => Ok(()),
            });
        if let Err(e) = read {
            eprintln!("достижения игрока не прочитаны: {e}");
        }
    }

    pub(super) fn save_advancements(&self, id: u64) {
        let (Some(saved), Some(player)) = (self.saved, self.players.get(&id)) else {
            return;
        };
        let text = player.advances.write(&self.shared.advancements);
        if let Err(e) = saved.dir.save_advancements(player.uuid, &text) {
            eprintln!("достижения игрока не сохранены: {e}");
        }
    }

    /// Засчитывает критерий (`PlayerAdvancements.award`); `false`, если он уже засчитан.
    pub(super) fn award_criterion(&mut self, id: u64, spot: Spot) -> bool {
        let all = &self.shared.advancements;
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let progress = &mut player.advances;
        if progress.has(spot) {
            return false;
        }
        let was = progress.done(all, spot.0);
        progress.set(all, spot, Some(now_millis()));
        progress.changed.insert(spot.0);
        if !was && progress.done(all, spot.0) {
            progress.roots.insert(all.root_of(spot.0));
            self.reward(id, spot.0);
        }
        true
    }

    /// Отбирает критерий (`PlayerAdvancements.revoke`); `false`, если его и не было.
    pub(super) fn revoke_criterion(&mut self, id: u64, spot: Spot) -> bool {
        let all = &self.shared.advancements;
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let progress = &mut player.advances;
        if !progress.has(spot) {
            return false;
        }
        let was = progress.done(all, spot.0);
        progress.set(all, spot, None);
        progress.changed.insert(spot.0);
        if was && !progress.done(all, spot.0) {
            progress.roots.insert(all.root_of(spot.0));
        }
        true
    }

    /// Все критерии из списка, которым подходит событие и которые еще не засчитаны.
    fn matching(&self, id: u64, spots: &[Spot], event: Event) -> Vec<Spot> {
        let all = &self.shared.advancements;
        let Some(player) = self.players.get(&id) else {
            return Vec::new();
        };
        spots
            .iter()
            .copied()
            .filter(|&(at, c)| {
                !player.advances.has((at, c)) && all.list[at].criteria[c].trigger.matches(event)
            })
            .collect()
    }

    /// Сообщает достижениям о событии.
    pub(super) fn achieve(&mut self, id: u64, event: Event) {
        let listeners = &self.shared.advancements.listeners;
        let spots = match event {
            Event::Biome(_) => &listeners.biomes,
            _ => &listeners.events,
        };
        for spot in self.matching(id, spots, event) {
            self.award_criterion(id, spot);
        }
    }

    /// Рецепт открылся в книге.
    pub(super) fn achieve_recipe(&mut self, id: u64, recipe: &str) {
        let listeners = &self.shared.advancements.listeners;
        for &spot in listeners.recipes.get(recipe).into_iter().flatten() {
            self.award_criterion(id, spot);
        }
    }

    /// Награды за полученное достижение и объявление о нем.
    fn reward(&mut self, id: u64, at: usize) {
        let shared = self.shared;
        let advancement = &shared.advancements.list[at];
        if advancement.experience > 0 {
            self.give_points(id, advancement.experience);
        }
        self.award_recipes(id, &advancement.recipes);
        for table in &advancement.loot {
            let mut slots: Vec<Option<Stack>> = vec![None; 27];
            let seed = self.random.next_long();
            shared
                .loot
                .fill(&shared.item_table, table, seed, None, None, &mut slots);
            for stack in slots.into_iter().flatten() {
                let Some(player) = self.players.get_mut(&id) else {
                    return;
                };
                let count = add_to_inventory(&shared.item_table, player, &stack);
                if count > 0 {
                    self.throw(id, Stack { count, ..stack });
                }
            }
            self.send_inventory(id);
        }
        let Some(display) = &advancement.display else {
            return;
        };
        if !display.announce || !shared.rules.on(Rule::ShowAdvancementMessages) {
            return;
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let name = self.team_name(&player.name, Text::literal(player.name.clone()));
        let key = format!("chat.type.advancement.{}", display.frame.name());
        let title = advancement_name(advancement);
        self.announce(&Text::translate(key, vec![name, title]));
    }

    /// Новые и выросшие стопки инвентаря.
    fn check_inventory(&mut self, id: u64) {
        let all = &self.shared.advancements;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let now = player
            .inventory
            .iter()
            .map(|s| s.as_ref().map_or((0, 0), |s| (s.item, s.count)));
        if now.clone().eq(player.advances.carried.iter().copied()) {
            return;
        }
        let now: Vec<(i32, i32)> = now.collect();
        let before = std::mem::replace(&mut player.advances.carried, now.clone());
        let mut hit = Vec::new();
        for (slot, &(item, count)) in now.iter().enumerate() {
            if count > 0 && before.get(slot) != Some(&(item, count)) {
                hit.extend(all.listeners.items.get(&item).into_iter().flatten());
            }
        }
        let held = now.iter().filter(|s| s.1 > 0);
        let occupied = held.clone().count() as i32;
        for &(at, c) in &all.listeners.wide {
            if let Trigger::InventoryChanged {
                occupied: wanted,
                items,
            } = &all.list[at].criteria[c].trigger
                && occupied >= *wanted
                && items.iter().all(|m| held.clone().any(|s| m.test(s.0)))
            {
                hit.push((at, c));
            }
        }
        for spot in hit {
            self.award_criterion(id, spot);
        }
    }

    /// Критерии, которые зависят от того, где игрок и что на нем сейчас.
    fn check_surroundings(&mut self, id: u64, biome_turn: bool) {
        let shared = self.shared;
        let all = &shared.advancements;
        let listeners = &all.listeners;
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let pending = |spots: &[Spot]| -> Vec<Spot> {
            let left = spots.iter().copied();
            left.filter(|&s| !player.advances.has(s)).collect()
        };
        let mut hit = pending(&listeners.tick);
        let effects = pending(&listeners.effects);
        hit.extend(effects.into_iter().filter(|&(at, c)| {
            let Trigger::Effects(wanted) = &all.list[at].criteria[c].trigger else {
                return false;
            };
            wanted.iter().all(|name| {
                player.vitals.effects.iter().any(|e| {
                    let known = shared.effects.get(e.effect);
                    known.is_some_and(|k| &k.name == name)
                })
            })
        }));
        let blocks = pending(&listeners.blocks);
        if !blocks.is_empty() {
            let [x, y, z] = player.position;
            let span = |from: f64, to: f64| from.floor() as i32..=to.floor() as i32;
            let reg = &shared.world.blocks.reg;
            let mut inside = BTreeSet::new();
            for bx in span(x - 0.3, x + 0.3) {
                for by in span(y, y + 1.8) {
                    for bz in span(z - 0.3, z + 0.3) {
                        inside.insert(reg.name(self.block((bx, by, bz))));
                    }
                }
            }
            hit.extend(blocks.into_iter().filter(|&(at, c)| {
                matches!(&all.list[at].criteria[c].trigger,
                    Trigger::EnterBlock(names) if names.iter().any(|n| inside.contains(n.as_str())))
            }));
        }
        let feet = block_of(player.position);
        let alive = player.vitals.alive();
        for spot in hit {
            self.award_criterion(id, spot);
        }
        let dimension = self.dimension.id;
        let came_from = self.players.get_mut(&id).and_then(|player| {
            let now = alive.then_some(dimension);
            std::mem::replace(&mut player.advances.dimension, now)
        });
        if let Some(from) = came_from.filter(|&from| alive && from != dimension) {
            self.achieve(
                id,
                Event::Dimension {
                    from,
                    to: dimension,
                },
            );
        }
        if biome_turn {
            let biome = self.biome_at(feet);
            self.achieve(id, Event::Biome(biome));
        }
    }

    pub(super) fn tick_advancements(&mut self) {
        let biome_turn = self.ticks % 20 == 0;
        let ids: Vec<u64> = self.players.keys().copied().collect();
        for id in ids {
            self.check_inventory(id);
            self.check_surroundings(id, biome_turn);
            self.flush_advancements(id, true);
        }
    }

    pub(super) fn flush_advancements(&mut self, id: u64, show: bool) {
        let all = &self.shared.advancements;
        if let Some(player) = self.players.get_mut(&id)
            && let Some(packet) = player.advances.flush(all, show)
        {
            player.out.packet(packet);
        }
    }

    /// Выдает или забирает все критерии достижения; `false`, если менять нечего.
    pub(super) fn set_advancement(&mut self, id: u64, at: usize, grant: bool) -> bool {
        let all = &self.shared.advancements;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if grant && player.advances.done(all, at) {
            return false;
        }
        let mut changed = false;
        for criterion in 0..all.list[at].criteria.len() {
            changed |= if grant {
                self.award_criterion(id, (at, criterion))
            } else {
                self.revoke_criterion(id, (at, criterion))
            };
        }
        changed
    }

    /// Клиент открыл вкладку дерева (`setSelectedTab`).
    pub(super) fn select_tab(&mut self, id: u64, tab: Option<&str>) {
        let all = &self.shared.advancements;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let found = tab.and_then(|name| all.by_name.get(name)).copied();
        let found =
            found.filter(|&at| all.list[at].parent.is_none() && all.list[at].display.is_some());
        if tab.is_some() && found != player.advances.tab {
            player.advances.tab = found;
            let name = found.map(|at| all.list[at].name.as_str());
            player.out.packet(play::select_advancements_tab(name));
        }
    }
}
