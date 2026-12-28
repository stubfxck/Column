//! Подсказки по Tab (`handleCustomCommandSuggestions`): клиент спрашивает сервер там, где сам не
//! знает перечня.

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_storage::CLOCK_NAMES;

use super::{Dimensions, Source, known, translate};
use crate::command::args::Context;
use crate::command::tree::Cursor;
use crate::command::{Selector, Value};

const ASK_SERVER: &str = "minecraft:ask_server";
/// Больше ваниль не присылает.
const LIMIT: usize = 1000;

/// Что предложить: слово и пояснение.
#[derive(Default)]
struct Offers {
    /// Набранное начало слова в нижнем регистре.
    typed: String,
    found: Vec<(String, Option<Text>)>,
}

/// `SharedSuggestionProvider.matchesSubStr`: с начала или после `.`, `_`, `/`.
fn matches(typed: &str, name: &str) -> bool {
    name.starts_with(typed)
        || name
            .match_indices(['.', '_', '/'])
            .any(|(at, _)| name[at + 1..].starts_with(typed))
}

impl Offers {
    fn words<S: AsRef<str>>(&mut self, words: impl IntoIterator<Item = S>) {
        for word in words {
            let word = word.as_ref();
            if matches(&self.typed, &word.to_lowercase()) {
                self.found.push((word.to_string(), None));
            }
        }
    }

    /// Имена реестров: без `:` набранное сравнивается и с пространством, и с путем.
    fn ids<S: AsRef<str>>(&mut self, ids: impl IntoIterator<Item = S>, prefix: &str) {
        let typed = match self.typed.strip_prefix(prefix) {
            Some(typed) => typed,
            None if prefix.starts_with(&self.typed) => "",
            None => return,
        };
        for id in ids {
            let id = id.as_ref();
            let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
            let fits = if typed.contains(':') {
                matches(typed, id)
            } else {
                matches(typed, space) || matches(typed, path)
            };
            if fits {
                self.found.push((format!("{prefix}{id}"), None));
            }
        }
    }

    /// Ники и селекторы (`EntitySelectorParser.fillSuggestions`).
    fn holders(&mut self, names: Vec<String>, selectors: bool) {
        if !self.typed.starts_with('@') {
            self.words(names);
        }
        if selectors && (self.typed.is_empty() || self.typed == "@") {
            for (word, about) in [
                ("@p", "nearestPlayer"),
                ("@a", "allPlayers"),
                ("@r", "randomPlayer"),
                ("@s", "self"),
                ("@e", "allEntities"),
                ("@n", "nearestEntity"),
            ] {
                let about = format!("argument.entity.selector.{about}");
                let about = translate(&about, Vec::new());
                self.found.push((word.to_string(), Some(about)));
            }
        }
    }
}

/// `StringArgumentType.escapeIfRequired`.
fn escaped(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-.+".contains(c);
    if text.chars().all(plain) {
        text.to_string()
    } else {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn word<'a>(at: &'a Cursor, name: &str) -> Option<&'a str> {
    at.path.iter().find_map(|step| match &step.value {
        Some(Value::Text(text)) if step.name == name => Some(text.as_str()),
        _ => None,
    })
}

fn chosen<'a>(at: &'a Cursor, name: &str) -> Option<&'a Selector> {
    at.path.iter().find_map(|step| match &step.value {
        Some(Value::Selector(selector)) if step.name == name => Some(selector),
        _ => None,
    })
}

fn passed(at: &Cursor, name: &str) -> bool {
    at.path.iter().any(|step| step.name == name)
}

impl Dimensions<'_, '_> {
    pub(crate) fn run_suggestions(&mut self) {
        let mut queued = Vec::new();
        for game in &mut self.games {
            queued.append(&mut game.suggests);
        }
        for (id, transaction, line) in queued {
            if let Some(source) = self.player_source(id) {
                self.suggest(&source, id, transaction, &line);
            }
        }
    }

    fn suggest(&mut self, source: &Source, id: u64, transaction: i32, line: &str) {
        let shared = self.shared;
        let resources = |registry: &str, name: &str| known(shared, registry, name);
        let context = Context {
            data: &shared.world.blocks,
            selectors: source.level >= 2,
            resources: &resources,
        };
        let slash = usize::from(line.starts_with('/'));
        let command = &line[slash..];
        let at = shared.commands.cursor(command, source.level, &context);
        let typed = &command[at.start..];
        let mut offers = Offers {
            typed: typed.to_lowercase(),
            found: Vec::new(),
        };
        for (name, literal, provider) in shared.commands.continuations(at.node, source.level) {
            if literal {
                if name.to_lowercase().starts_with(&offers.typed) {
                    offers.found.push((name.to_string(), None));
                }
            } else if provider == Some(ASK_SERVER) {
                self.offer(source, &at, name, &mut offers);
            }
        }
        let mut found = offers.found;
        found.sort_by_key(|(word, _)| word.to_lowercase());
        found.dedup_by(|a, b| a.0 == b.0);
        found.truncate(LIMIT);
        let entries: Vec<_> = found
            .into_iter()
            .map(|(word, about)| (word, about.map(|a| a.tag())))
            .collect();
        // клиент считает в единицах UTF-16 от начала своей строки
        let units = |text: &str| text.encode_utf16().count() as i32;
        let start = units(&line[..slash + at.start]);
        let packet = play::command_suggestions(transaction, start, units(typed), &entries);
        if let Some(player) = self.games[source.game].players.get(&id) {
            player.out.packet(packet);
        }
    }

    fn online(&self) -> Vec<String> {
        let players = self.games.iter().flat_map(|g| g.players.values());
        players.map(|p| p.name.clone()).collect()
    }

    /// Перечень для довода с этим именем.
    fn offer(&mut self, source: &Source, at: &Cursor, argument: &str, offers: &mut Offers) {
        let shared = self.shared;
        let command = shared.commands.innermost(&at.path);
        match (command, argument) {
            ("advancement", "criterion") => {
                let list = &shared.advancements;
                let found = word(at, "advancement").and_then(|name| {
                    let name = crate::datapacks::full_id(name);
                    list.by_name.get(&name)
                });
                if let Some(&found) = found {
                    offers.words(list.list[found].criteria.iter().map(|c| &c.name));
                }
            }
            ("attribute", "id") => self.offer_modifiers(source, at, offers),
            (_, "id") if passed(at, "stopwatch") || command == "stopwatch" => {
                let watches = shared.stopwatches.lock().expect("секундомеры");
                offers.ids(watches.keys(), "");
            }
            (_, "id") => {
                let bars = shared.bossbars.lock().expect("полосы боссов");
                offers.ids(bars.bars().map(|(id, _)| id), "");
            }
            (_, "target" | "source") if passed(at, "storage") => {
                let storage = shared.storage.lock().expect("хранилище");
                offers.ids(storage.ids(), "");
            }
            ("data", "target") => {
                let storage = shared.storage.lock().expect("хранилище");
                offers.ids(storage.ids(), "");
            }
            ("datapack", "name") if passed(at, "enable") => {
                offers.words(self.packs.disabled.iter().map(|p| escaped(p)));
            }
            ("datapack", "name" | "existing") => {
                offers.words(self.packs.enabled.iter().map(|p| escaped(p)));
            }
            ("deop", "targets") => {
                let ops = shared.ops.lock().expect("операторы");
                offers.words(ops.names());
            }
            ("op", "targets") => {
                let online = self.online();
                let ops = shared.ops.lock().expect("операторы");
                let taken: Vec<&str> = ops.names().collect();
                offers.words(online.iter().filter(|n| !taken.contains(&n.as_str())));
            }
            ("pardon", "targets") => {
                let access = shared.access.lock().expect("списки доступа");
                offers.words(access.player_bans().map(|(name, _)| name));
            }
            ("pardon-ip", "target") => {
                let access = shared.access.lock().expect("списки доступа");
                offers.words(access.address_bans().map(|(ip, _)| ip));
            }
            ("whitelist", "targets") => {
                let online = self.online();
                let access = shared.access.lock().expect("списки доступа");
                let listed = access.listed_names();
                if passed(at, "add") {
                    offers.words(online.iter().filter(|n| !listed.contains(&n.as_str())));
                } else {
                    offers.words(listed);
                }
            }
            (_, "target" | "targets" | "source" | "members") => {
                offers.holders(self.online(), source.level >= 2);
            }
            (_, "name") if passed(at, "tag") || command == "tag" => {
                self.offer_tags(source, at, offers);
            }
            (_, "function" | "name") if passed(at, "clear") => {
                offers.words(self.schedule.ids());
            }
            (_, "function" | "name") => {
                offers.ids(self.library.tags.keys(), "#");
                offers.ids(self.library.functions.keys(), "");
            }
            ("random", "sequence") => offers.ids(shared.loot.sequences().names(), ""),
            ("tick", "rate") => offers.words(["20"]),
            ("tick", "time") if passed(at, "step") => offers.words(["1t", "1s"]),
            ("tick", "time") => offers.words(["60s", "1d", "3d"]),
            ("time", "timemarker" | "timeline") => {
                let own = self.games[source.game].clock_index();
                let named = word(at, "clock");
                let clock = named
                    .and_then(|name| CLOCK_NAMES.iter().position(|&c| c == name))
                    .unwrap_or(own);
                if argument == "timemarker" {
                    offers.ids(shared.timelines.shown_markers(clock), "");
                } else {
                    offers.ids(shared.timelines.of_clock(clock), "");
                }
            }
            ("trigger", "objective") => {
                let board = shared.scoreboard.lock().expect("табло");
                let open = board.objectives().iter().filter(|o| {
                    o.criteria == "trigger"
                        && board
                            .score(&source.name, &o.name)
                            .is_some_and(|score| !score.locked)
                });
                offers.words(open.map(|o| &o.name));
            }
            _ => {}
        }
    }

    fn offer_modifiers(&mut self, source: &Source, at: &Cursor, offers: &mut Offers) {
        let Some(found) = chosen(at, "target").and_then(|s| self.entities(source, s).ok()) else {
            return;
        };
        let kind = word(at, "attribute").and_then(|a| self.shared.effects.attribute_id(a));
        let (Some(found), Some(kind)) = (found.first(), kind) else {
            return;
        };
        let game = &self.games[found.game];
        if let Some(player) = found.mob.is_none().then(|| game.players.get(&found.id)) {
            let player = player.into_iter();
            let own = player.flat_map(|p| game.attribute_modifiers(p, kind));
            offers.ids(own.map(|m| m.key.to_string()), "");
        }
    }

    fn offer_tags(&mut self, source: &Source, at: &Cursor, offers: &mut Offers) {
        let Some(found) = chosen(at, "targets").and_then(|s| self.entities(source, s).ok()) else {
            return;
        };
        offers.words(found.iter().flat_map(|f| f.tags.iter()));
    }
}
