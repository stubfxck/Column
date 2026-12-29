//! Исполнение команд. Оно идет в общем цикле: командам видны все измерения сразу.

use std::sync::{Arc, Mutex};
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::atomic::Ordering;

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_storage::{CLOCK_NAMES, WeatherData};
use column_worldgen::dimension::Dimension;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::Game;
use super::actions::chunk_of_block;
use super::dimensions::Dimensions;
use super::dragon::{DRAGON, SIZE};
use super::health::Cause;
use crate::ops::format_uuid;
use crate::Shared;
use crate::command::item_input::ItemInput;
use crate::auth;
use crate::access::Ban;
use crate::command::args::{Context, java_float};
use crate::command::nbt_path;
use crate::command::selector::{Query, Range, Sort, TypeFilter};
use crate::command::{
    self, BlockFilter, BlockInput, Command, Coord, Coords, Facing, FillMode, ItemFilter, Message,
    Selector, SetMode, Sky, Teleport, TimeAction, Whitelist, XpAction,
};
use crate::connection::offline_uuid;
use crate::effects::{INFINITE, Instance};
use crate::game::health::DIFFICULTIES;
use crate::placement::{self, Pos};
use crate::properties;
use crate::rules::{RULES, Rule};

/// Ошибка команды, ее видит только вызвавший.
/// Число, которое команда возвращает (`execute store`), или отказ.
type Outcome = Result<i32, Text>;

/// Высота глаз стоящего игрока над ногами.
const EYE_HEIGHT: f64 = 1.62;

mod advancement;
mod announce;
mod area;
mod attribute;
mod blocks;
mod board;
mod data;
mod entity;
mod execute;
mod function;
mod item;
mod loot;
mod objects;
mod suggest;
mod waypoint;
mod locate;
pub(super) mod queue;
mod server;
mod world;

pub(super) use area::Spreading;
pub(super) use locate::Waiting;

/// Кто вызвал команду (`CommandSourceStack`).
#[derive(Clone)]
pub(super) struct Source {
    /// Кому идет ответ: набравший команду игрок; `None` у консоли.
    viewer: Option<u64>,
    /// Кто выполняет: номер в списке селектора.
    entity: Option<u64>,
    /// Он же, если это игрок.
    player: Option<u64>,
    level: u8,
    name: String,
    /// Показанное имя исполнителя, если его подменил `execute as`.
    shown: Option<Text>,
    /// Номер измерения, где он стоит.
    game: usize,
    position: [f64; 3],
    rotation: (f32, f32),
    /// `execute anchored eyes` и высота глаз исполнителя.
    anchored: bool,
    eye: f64,
    /// Кто ждет итог (`execute store`).
    stores: Vec<execute::Sink>,
    /// Внутри функции: ни ответов, ни ошибок.
    silent: bool,
    /// Куда копится ответ для RCON.
    remote: Option<Arc<Mutex<String>>>,
    /// Ветка `execute`: ее ошибки никому не показывают.
    forked: bool,
    /// Командный блок: ответы идут в его последний вывод.
    block: Option<blocks::Record>,
}

impl Source {
    /// Точка по доводу: `^` отсчитывается от глаз, если так велели.
    fn point(&self, coords: &Coords) -> [f64; 3] {
        let mut origin = self.position;
        if self.anchored && matches!(coords, Coords::Local(_)) {
            origin[1] += self.eye;
        }
        coords.resolve(origin, self.rotation)
    }
}

/// Игрок, найденный селектором.
#[derive(Debug, Clone)]
struct Found {
    game: usize,
    id: u64,
    uuid: u128,
    name: String,
    position: [f64; 3],
    rotation: (f32, f32),
    mode: u8,
    level: i32,
    alive: bool,
    /// Метки `/tag`.
    tags: BTreeSet<String>,
    /// Номер сущности и что это; у игрока нет.
    mob: Option<(i32, Other)>,
    /// Имя существа с бирки.
    custom: Option<column_worldgen::nbt::Tag>,
}

/// Найденное, что не игрок.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Other {
    /// Существо этого вида.
    Mob(usize),
    Dragon,
    /// Прочие сущности по номеру вида в реестре.
    Object(i32),
}

/// Ключи игроков идут с нуля, ключи существ в списке селектора считаются с конца.
fn mob_key(entity: i32) -> u64 {
    u64::MAX - entity.unsigned_abs() as u64
}

/// Время как итог команды (`TimeCommand.wrapTime`).
fn wrap_time(ticks: i64) -> i32 {
    (ticks % 2_147_483_647) as i32
}

fn squared(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

/// Есть ли запись реестра; с `#` спрашивают про тег.
fn known(shared: &Shared, registry: &str, name: &str) -> bool {
    if let Some(registry) = registry.strip_prefix('#') {
        let registry = registry.trim_start_matches("minecraft:");
        return shared.registries.tag(registry, name).is_some();
    }
    let registry = registry.trim_start_matches("minecraft:");
    if registry == "loot_table" {
        return shared.loot.has(name);
    }
    shared.registries.id(registry, name).is_ok()
}

/// `Mth.wrapDegrees`: угол в промежутке от -180 до 180.
fn wrap(angle: f32) -> f32 {
    (angle + 180.0).rem_euclid(360.0) - 180.0
}

fn error(key: &str) -> Text {
    Text::translate(key, Vec::new())
}

fn translate(key: &str, args: Vec<Text>) -> Text {
    Text::translate(key, args)
}

/// Название эффекта из языкового файла клиента.
fn effect_label(name: &str) -> Text {
    translate(&format!("effect.{}", name.replace(':', ".")), Vec::new())
}

fn number(value: impl ToString) -> Text {
    Text::literal(value.to_string())
}

/// Перечень через серую запятую (`ComponentUtils.formatList`).
fn list(items: impl IntoIterator<Item = Text>) -> Text {
    let mut out = Text::literal("");
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out = out.append(Text::literal(", ").colored("gray"));
        }
        out = out.append(item);
    }
    out
}

fn wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// Поворот `(yaw, pitch)` лицом из `from` на `to` (`Entity.lookAt`).
fn look(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let [x, y, z] = std::array::from_fn(|i| to[i] - from[i]);
    let flat = (x * x + z * z).sqrt();
    let yaw = z.atan2(x).to_degrees() as f32 - 90.0;
    let pitch = -(y.atan2(flat).to_degrees()) as f32;
    (wrap_degrees(yaw), wrap_degrees(pitch))
}

fn containing(position: [f64; 3]) -> Pos {
    let [x, y, z] = position.map(|v| v.floor() as i32);
    (x, y, z)
}

/// Под каким именем сущность числится в табло: у игрока ник, у существа UUID.
fn board_key(found: &Found) -> String {
    match found.mob {
        Some(_) => format_uuid(found.uuid),
        None => found.name.clone(),
    }
}

impl Dimensions<'_, '_> {
    /// Исполняет то, что набрали игроки с прошлого раза.
    pub(super) fn run_commands(&mut self) {
        let mut queued = Vec::new();
        for game in &mut self.games {
            queued.append(&mut game.commands);
        }
        for (id, line) in queued {
            // предыдущая команда могла перенести или выгнать игрока
            if let Some(source) = self.player_source(id) {
                self.execute(&source, &line);
            }
        }
    }

    fn player_source(&self, id: u64) -> Option<Source> {
        let at = self
            .games
            .iter()
            .position(|g| g.players.contains_key(&id))?;
        let player = &self.games[at].players[&id];
        Some(Source {
            viewer: Some(id),
            entity: Some(id),
            player: Some(id),
            level: self.games[at].permission(player.uuid),
            name: player.name.clone(),
            shown: None,
            game: at,
            position: player.position,
            rotation: player.rotation,
            anchored: false,
            eye: player.eye_height(),
            stores: Vec::new(),
            forked: false,
            silent: false,
            remote: None,
            block: None,
        })
    }

    /// Команда по RCON (`RconConsoleSource`): права консоли, ответы копятся в строку.
    pub(super) fn remote_command(&mut self, line: &str) -> String {
        let answer = Arc::new(Mutex::new(String::new()));
        let mut source = self.console_source();
        source.name = "Rcon".into();
        source.remote = Some(answer.clone());
        self.execute(&source, line);
        std::mem::take(&mut *answer.lock().expect("ответ RCON"))
    }

    /// Команда из консоли: права полные, стоит в точке появления.
    pub(super) fn console_command(&mut self, line: &str) {
        let source = self.console_source();
        self.execute(&source, line);
    }

    fn console_source(&self) -> Source {
        Source {
            viewer: None,
            entity: None,
            player: None,
            level: 4,
            name: "Server".into(),
            shown: None,
            game: 0,
            position: self.games[0].spawn,
            rotation: (0.0, 0.0),
            anchored: false,
            eye: 0.0,
            stores: Vec::new(),
            forked: false,
            silent: false,
            remote: None,
            block: None,
        }
    }

    /// Селектор из компонента текста.
    fn parse_selector(&self, input: &str) -> Option<Selector> {
        let shared = self.shared;
        let resources = |registry: &str, name: &str| known(shared, registry, name);
        let context = Context {
            data: &shared.world.blocks,
            selectors: true,
            resources: &resources,
        };
        command::selector_from(input, &context)
    }

    fn execute(&mut self, source: &Source, line: &str) {
        let shared = self.shared;
        let resources = |registry: &str, name: &str| known(shared, registry, name);
        let context = Context {
            data: &shared.world.blocks,
            selectors: source.level >= 2,
            resources: &resources,
        };
        match command::parse(&shared.commands, line, source.level, &context) {
            Ok(command) => self.drain(queue::Task::Command {
                command: Arc::new(command),
                source: Box::new(source.clone()),
                returning: false,
            }),
            Err(e) => {
                for part in e.report(line) {
                    self.send(source, part);
                }
            }
        }
    }

    /// Команда кончилась (`CommandResultCallback`).
    fn finish(&mut self, source: &Source, outcome: Outcome) {
        let (success, result) = match outcome {
            Ok(result) => (true, result),
            Err(message) => {
                self.complain(source, message);
                (false, 0)
            }
        };
        self.store_results(&source.stores, success, result);
    }

    /// Отказ (`handleError`): в ветках `execute` молчит.
    fn complain(&self, source: &Source, message: Text) {
        if !source.forked {
            self.fail(source, message);
        }
    }

    /// Красный ответ вызвавшему (`sendFailure`); команда при этом не считается сорвавшейся.
    fn fail(&self, source: &Source, message: Text) -> i32 {
        self.send(source, Text::literal("").append(message).colored("red"));
        0
    }

    /// Ответ вызвавшему (`sendSuccess`): игроку не идет при выключенном `send_command_feedback`.
    fn tell(&self, source: &Source, text: Text) {
        // консоли отвечают всегда, блоку и игроку по правилу
        let console = source.viewer.is_none() && source.block.is_none();
        if console || self.shared.rules.on(Rule::SendCommandFeedback) {
            self.send(source, text);
        }
    }

    /// Сообщение вызвавшему, что бы ни стояло в правилах: ошибки.
    fn send(&self, source: &Source, text: Text) {
        if source.silent {
            return;
        }
        if let Some(record) = &source.block {
            *record.lock().expect("вывод блока") = Some(text);
            return;
        }
        match source.viewer {
            Some(id) => {
                let packet = play::system_chat(&text, false);
                for game in &self.games {
                    if let Some(player) = game.players.get(&id) {
                        player.out.packet(packet.clone());
                    }
                }
            }
            None => {
                let text = self.shared.language.render(&text);
                match &source.remote {
                    Some(answer) => answer.lock().expect("ответ RCON").push_str(&text),
                    None => println!("{text}"),
                }
            }
        }
    }

    /// Ответ об удачном действии, о нем узнают и другие операторы
    /// (`CommandSourceStack.sendSuccess`).
    fn report(&self, source: &Source, text: Text) {
        if source.silent {
            return;
        }
        let admin = translate(
            "chat.type.admin",
            vec![self.source_name(source), text.clone()],
        )
        .colored("gray")
        .italic();
        self.tell(source, text);
        let rules = &self.shared.rules;
        if source.block.is_some() && !rules.on(Rule::CommandBlockOutput) {
            return;
        }
        if rules.on(Rule::SendCommandFeedback) {
            let packet = play::system_chat(&admin, false);
            for game in &self.games {
                for (&id, player) in &game.players {
                    if Some(id) != source.viewer && game.permission(player.uuid) > 0 {
                        player.out.packet(packet.clone());
                    }
                }
            }
        }
        let from_game = source.viewer.is_some() || source.block.is_some();
        if from_game && rules.on(Rule::LogAdminCommands) {
            println!("{}", self.shared.language.render(&admin));
        }
    }

    /// Сообщение всем игрокам и в консоль.
    fn say(&mut self, text: &Text) {
        self.games[0].announce(text);
        self.settle();
    }

    /// Все игроки в порядке входа.
    fn roster_found(&self) -> Vec<Found> {
        let mut out: Vec<Found> = self
            .games
            .iter()
            .enumerate()
            .flat_map(|(at, game)| {
                game.players.iter().map(move |(&id, p)| Found {
                    game: at,
                    id,
                    uuid: p.uuid,
                    name: p.name.clone(),
                    position: p.position,
                    rotation: p.rotation,
                    mode: p.game_mode,
                    level: p.xp.level,
                    alive: p.vitals.alive(),
                    tags: p.tags.clone(),
                    mob: None,
                    custom: None,
                })
            })
            .collect();
        out.sort_by_key(|p| p.id);
        out
    }

    /// Все существа по номерам сущностей.
    fn mobs_found(&self) -> Vec<Found> {
        let kinds = &self.shared.kinds;
        let mut out: Vec<Found> = self
            .games
            .iter()
            .enumerate()
            .flat_map(|(at, game)| game.mob_views().map(move |(entity, mob)| (at, entity, mob)))
            .map(|(at, entity, mob)| Found {
                game: at,
                id: mob_key(entity),
                uuid: mob.uuid,
                name: self.shared.language.render(
                    &mob.name
                        .clone()
                        .map_or_else(|| kinds.get(mob.kind).title(), Text::raw),
                ),
                position: mob.position,
                rotation: mob.rotation,
                mode: u8::MAX,
                level: 0,
                alive: mob.alive,
                tags: mob.tags,
                mob: Some((entity, Other::Mob(mob.kind))),
                custom: mob.name,
            })
            .collect();
        let title = self
            .shared
            .language
            .render(&self.other_title(Other::Dragon));
        for (at, game) in self.games.iter().enumerate() {
            out.extend(
                game.dragon_views()
                    .map(|(entity, uuid, position, yaw, tags)| Found {
                        game: at,
                        id: mob_key(entity),
                        uuid,
                        name: title.clone(),
                        position,
                        rotation: (yaw, 0.0),
                        mode: u8::MAX,
                        level: 0,
                        alive: true,
                        tags: tags.clone(),
                        mob: Some((entity, Other::Dragon)),
                        custom: None,
                    }),
            );
        }
        out.sort_by_key(|p| p.mob.map(|(entity, _)| entity));
        out
    }

    /// Нужно ли перебирать вещи и снаряды: селектор одного вида существ их не выберет.
    fn may_be_object(&self, selector: &Selector) -> bool {
        let Selector::Query(query) = selector else {
            return true;
        };
        !query.types.iter().any(|(kind, not)| {
            !not && match kind {
                TypeFilter::Other(name) => self.shared.kinds.find(name).is_some(),
                TypeFilter::Player => true,
                TypeFilter::Tag(_) => false,
            }
        })
    }

    /// Имя вида по номеру из реестра сущностей.
    fn entity_type_name(&self, kind: i32) -> &str {
        let mut all = self.shared.registries.entries("entity_type");
        all.find(|e| e.1 == kind).map_or("", |e| e.0)
    }

    fn objects_found(&self) -> Vec<Found> {
        let mut out = Vec::new();
        for (at, game) in self.games.iter().enumerate() {
            for (entity, record) in game.object_records() {
                let id = record.get("id").and_then(Tag::as_str);
                let Some(kind) = id.and_then(|n| self.shared.registries.id("entity_type", n).ok())
                else {
                    continue;
                };
                let number = |list: &str, i: usize| match record.get(list) {
                    Some(Tag::List(values)) => match values.get(i) {
                        Some(&Tag::Double(v)) => v,
                        Some(&Tag::Float(v)) => f64::from(v),
                        _ => 0.0,
                    },
                    _ => 0.0,
                };
                let uuid = match record.get("UUID") {
                    Some(Tag::IntArray(words)) => words
                        .iter()
                        .fold(0, |all, &w| all << 32 | u128::from(w as u32)),
                    _ => 0,
                };
                let title = self.other_title(Other::Object(kind));
                out.push(Found {
                    game: at,
                    id: mob_key(entity),
                    uuid,
                    name: self.shared.language.render(&title),
                    position: std::array::from_fn(|i| number("Pos", i)),
                    rotation: (number("Rotation", 0) as f32, number("Rotation", 1) as f32),
                    mode: u8::MAX,
                    level: 0,
                    alive: true,
                    tags: BTreeSet::new(),
                    mob: Some((entity, Other::Object(kind))),
                    custom: None,
                });
            }
        }
        out.sort_by_key(|p| p.mob.map(|(entity, _)| entity));
        out
    }

    fn other_title(&self, other: Other) -> Text {
        match other {
            Other::Object(kind) => {
                let name = self.entity_type_name(kind).replace(':', ".");
                Text::translate(format!("entity.{name}"), Vec::new())
            }
            Other::Mob(kind) => self.shared.kinds.get(kind).title(),
            Other::Dragon => translate("entity.minecraft.ender_dragon", Vec::new()),
        }
    }

    fn display(&self, found: &Found) -> Text {
        let own = self.own_name(found);
        let board = self.shared.scoreboard.lock().expect("табло");
        board.shown_name(&board_key(found), own)
    }

    /// Имя без команды: своя бирка, название вида или ник.
    fn own_name(&self, found: &Found) -> Text {
        if let Some(name) = &found.custom {
            return Text::raw(name.clone());
        }
        match found.mob {
            Some((_, other)) => self.other_title(other),
            None => Text::literal(found.name.clone()),
        }
    }

    /// Имя вызвавшего так, как его показывают (`getDisplayName`): у игрока с его командой.
    fn source_name(&self, source: &Source) -> Text {
        match (&source.shown, source.player) {
            (Some(shown), _) => shown.clone(),
            (None, Some(_)) => self.player_name(&source.name),
            (None, None) => source.name.clone().into(),
        }
    }

    fn select(&mut self, source: &Source, selector: &Selector) -> Vec<Found> {
        let mut all = self.roster_found();
        // существ находят только селекторы по сущностям и UUID
        let any = match selector {
            Selector::Entities | Selector::NearestEntity | Selector::Uuid(_) => true,
            Selector::Source => source.entity != source.player,
            Selector::Query(query) => match query.base {
                Selector::Entities | Selector::NearestEntity => true,
                Selector::Source => source.entity != source.player,
                _ => false,
            },
            _ => false,
        };
        if any {
            all.extend(self.mobs_found());
            if self.may_be_object(selector) {
                all.extend(self.objects_found());
            }
        }
        match selector {
            Selector::Name(name) => all.retain(|p| p.name.eq_ignore_ascii_case(name)),
            Selector::Uuid(uuid) => all.retain(|p| p.uuid == *uuid),
            Selector::Source => all.retain(|p| Some(p.id) == source.entity),
            Selector::Nearest | Selector::NearestEntity => {
                if *selector == Selector::NearestEntity {
                    all.retain(|p| p.alive);
                }
                all.sort_by(|a, b| {
                    squared(a.position, source.position)
                        .total_cmp(&squared(b.position, source.position))
                });
                all.truncate(1);
            }
            Selector::Random => {
                self.shuffle(source.game, &mut all);
                all.truncate(1);
            }
            Selector::Players => {}
            Selector::Entities => all.retain(|p| p.alive),
            Selector::Query(query) => self.query(source, query, &mut all),
        }
        all
    }

    fn shuffle(&mut self, game: usize, list: &mut [Found]) {
        for i in (1..list.len()).rev() {
            let j = self.games[game].random.next_int_bounded(i as i32 + 1);
            list.swap(i, j as usize);
        }
    }

    /// `EntitySelector.findEntities`: отсеять, упорядочить и отрезать лишних.
    fn query(&mut self, source: &Source, query: &Query, all: &mut Vec<Found>) {
        let shared = self.shared;
        let origin: [f64; 3] =
            std::array::from_fn(|i| query.origin[i].unwrap_or(source.position[i]));
        // ящик `dx`, `dy`, `dz` захватывает и блок самой точки
        let area = query.size.iter().any(Option::is_some).then(|| {
            std::array::from_fn::<(f64, f64), 3, _>(|i| {
                let side = query.size[i].unwrap_or(0.0);
                (origin[i] + side.min(0.0), origin[i] + side.max(0.0) + 1.0)
            })
        });
        let kind_name = |other: Other| match other {
            Other::Mob(kind) => shared.kinds.get(kind).name.as_str(),
            Other::Dragon => DRAGON,
            Other::Object(kind) => {
                let mut all = shared.registries.entries("entity_type");
                all.find(|e| e.1 == kind).map_or("", |e| e.0)
            }
        };
        let of_type = |kind: &TypeFilter, found: &Found| match kind {
            TypeFilter::Player => found.mob.is_none(),
            TypeFilter::Other(name) => found
                .mob
                .is_some_and(|(_, other)| kind_name(other) == *name),
            TypeFilter::Tag(name) => {
                let own = match found.mob {
                    Some((_, other)) => kind_name(other),
                    None => "minecraft:player",
                };
                let id = shared.registries.id("entity_type", own).ok();
                let list = shared.registries.tag("entity_type", name);
                id.is_some_and(|id| list.is_some_and(|l| l.contains(&id)))
            }
        };
        let board = (!query.teams.is_empty() || query.scores.is_some())
            .then(|| shared.scoreboard.lock().expect("табло"));
        all.retain(|p| {
            let (half, height) = match p.mob {
                None => (0.3, 1.8),
                Some((_, Other::Mob(kind))) => {
                    let kind = shared.kinds.get(kind);
                    (kind.width / 2.0, kind.height)
                }
                Some((_, Other::Dragon)) => (SIZE.0 / 2.0, SIZE.1),
                Some((_, Other::Object(_))) => (0.125, 0.25),
            };
            let body = [(-half, half), (0.0, height), (-half, half)];
            let inside = area.is_none_or(|area| {
                (0..3).all(|i| {
                    area[i].0 < p.position[i] + body[i].1 && area[i].1 > p.position[i] + body[i].0
                })
            });
            let far = squared(p.position, origin);
            let near = query.distance.is_none_or(|d| {
                d.min.is_none_or(|v| far >= v * v) && d.max.is_none_or(|v| far <= v * v)
            });
            let turned = |range: Option<Range<f32>>, angle: f32| {
                range.is_none_or(|range| {
                    let min = wrap(range.min.unwrap_or(0.0));
                    let max = wrap(range.max.unwrap_or(359.0));
                    let angle = wrap(angle);
                    if min > max {
                        angle >= min || angle <= max
                    } else {
                        angle >= min && angle <= max
                    }
                })
            };
            let alive = !matches!(query.base, Selector::Entities | Selector::NearestEntity);
            (query.base != Selector::Source || Some(p.id) == source.entity)
                && (alive || p.alive)
                && (!query.world_limited() || p.game == source.game)
                && inside
                && near
                && turned(query.yaw, p.rotation.0)
                && turned(query.pitch, p.rotation.1)
                && query.level.is_none_or(|level| level.holds(p.level))
                && query
                    .names
                    .iter()
                    .all(|(name, not)| (p.name == *name) != *not)
                && query
                    .modes
                    .iter()
                    .all(|&(mode, not)| (p.mode == mode) != not)
                && query
                    .types
                    .iter()
                    .all(|(kind, not)| of_type(kind, p) != *not)
                && board.as_ref().is_none_or(|board| {
                    let key = board_key(p);
                    let own = board.team_of(&key).map_or("", |t| t.name.as_str());
                    let in_teams = query.teams.iter().all(|(team, not)| (own == team) != *not);
                    let has_scores = query.scores.iter().flatten().all(|(objective, wanted)| {
                        board
                            .score(&key, objective)
                            .is_some_and(|s| wanted.holds(s.value))
                    });
                    in_teams && has_scores
                })
                && query.tags.iter().all(|(tag, not)| {
                    // пустое имя спрашивает про отсутствие меток вообще
                    let has = if tag.is_empty() {
                        p.tags.is_empty()
                    } else {
                        p.tags.contains(tag)
                    };
                    has != *not
                })
        });
        drop(board);
        // запись собирается только у прошедших остальные проверки, и до `limit`
        if !query.nbt.is_empty() {
            all.retain(|p| {
                let data = self.entity_data(p);
                query
                    .nbt
                    .iter()
                    .all(|(wanted, not)| nbt_path::matches(wanted, &data) != *not)
            });
        }
        match query.sort.unwrap_or(query.default_sort()) {
            Sort::Arbitrary => {}
            Sort::Nearest => all.sort_by(|a, b| {
                squared(a.position, origin).total_cmp(&squared(b.position, origin))
            }),
            Sort::Furthest => all.sort_by(|a, b| {
                squared(b.position, origin).total_cmp(&squared(a.position, origin))
            }),
            Sort::Random => self.shuffle(source.game, all),
        }
        all.truncate(query.limit.unwrap_or(query.default_limit()));
    }

    fn players(&mut self, source: &Source, selector: &Selector) -> Result<Vec<Found>, Text> {
        let mut found = self.select(source, selector);
        found.retain(|f| f.mob.is_none());
        if found.is_empty() {
            return Err(error("argument.entity.notfound.player"));
        }
        Ok(found)
    }

    fn entities(&mut self, source: &Source, selector: &Selector) -> Result<Vec<Found>, Text> {
        let found = self.select(source, selector);
        if found.is_empty() {
            return Err(error("argument.entity.notfound.entity"));
        }
        Ok(found)
    }

    /// Текст сообщения, где селекторы заменены именами.
    fn message(&mut self, source: &Source, message: &Message) -> Text {
        if message.parts.is_empty() {
            return Text::literal(message.text.clone());
        }
        let mut out = Text::literal("");
        let mut written = 0;
        for (from, to, selector) in &message.parts {
            out = out.append(message.text[written..*from].into());
            let names = self.select(source, selector);
            let names: Vec<Text> = names.iter().map(|p| self.display(p)).collect();
            out = out.append(list(names));
            written = *to;
        }
        out.append(message.text[written..].into())
    }

    fn perform(&mut self, source: &Source, command: Command, context: &Context) -> Outcome {
        match command {
            // эти две разбирает сама очередь
            Command::Execute(_) | Command::Return(_) => unreachable!("разобрано очередью"),
            Command::Function(command) => self.function_command(source, command),
            Command::Data(command) => self.data_command(source, command),
            Command::Help(asked) => self.help(source, asked.as_deref(), context),
            Command::DefaultGameMode(mode) => Ok(self.default_game_mode(source, mode)),
            Command::AutoSave(on) => self.set_autosave(source, on),
            Command::SpawnPoint {
                targets,
                pos,
                rotation,
            } => self.spawn_point(source, targets.as_ref(), pos, rotation),
            Command::Tags(targets, action) => self.tags(source, &targets, action),
            Command::TellRaw(targets, message) => self.tell_raw(source, &targets, &message),
            Command::Title(targets, action) => self.title(source, &targets, action),
            Command::PlaySound {
                sound,
                source: channel,
                targets,
                pos,
                volume,
                pitch,
                min_volume,
            } => {
                let noise = announce::Noise {
                    sound,
                    source: channel,
                    targets,
                    pos,
                    volume,
                    pitch,
                    min_volume,
                };
                self.play_sound(source, noise)
            }
            Command::Attribute {
                target,
                attribute,
                action,
            } => self.attribute(source, &target, &attribute, action),
            Command::Loot {
                target,
                source: from,
            } => self.loot_command(source, target, from),
            Command::Item {
                target,
                slot,
                from,
            } => self.item_command(source, target, slot, from),
            Command::Particle {
                particle,
                pos,
                delta,
                speed,
                count,
                force,
                viewers,
            } => {
                let burst = announce::Burst {
                    particle,
                    pos,
                    delta,
                    speed,
                    count,
                    force,
                    viewers,
                };
                self.particle(source, burst)
            }
            Command::StopSound(targets, channel, sound) => {
                self.stop_sound(source, &targets, channel, sound)
            }
            Command::List { uuids } => Ok(self.list_players(source, uuids)),
            Command::Seed => {
                let seed = translate("chat.square_brackets", vec![number(self.shared.world.seed)]);
                let text = translate("commands.seed.success", vec![seed.colored("green")]);
                self.tell(source, text);
                Ok(self.shared.world.seed as i32)
            }
            Command::Me(action) => {
                let action = self.message(source, &action);
                let args = vec![self.source_name(source), action];
                self.say(&translate("chat.type.emote", args));
                Ok(1)
            }
            Command::Say(message) => {
                let message = self.message(source, &message);
                let args = vec![self.source_name(source), message];
                self.say(&translate("chat.type.announcement", args));
                Ok(1)
            }
            Command::Msg(targets, message) => self.whisper(source, &targets, &message),
            Command::Teleport(teleport) => self.teleport(source, teleport),
            Command::Time { clock, action } => self.time(source, clock, action),
            Command::Waypoint(action) => self.waypoint(source, action),
            Command::Weather(sky, duration) => {
                self.weather(source, sky, duration);
                Ok(duration.unwrap_or(-1))
            }
            Command::GameRule(rule, value) => Ok(self.game_rule(source, rule, value)),
            Command::Difficulty(level) => self.difficulty(source, level),
            Command::GameMode(mode, targets) => self.game_mode(source, mode, targets),
            Command::Kill(targets) => self.kill(source, targets),
            Command::Summon(kind, pos, nbt) => self.summon(source, &kind, pos, nbt),
            Command::Experience(targets, action) => self.experience(source, &targets, action),
            Command::Effect(targets, effect, seconds, amplifier, particles) => {
                let mut new = Instance::new(self.effect_id(&effect)?, 0, amplifier);
                new.visible = particles;
                new.icon = particles;
                self.give_effect(source, &targets, &effect, seconds, new)
            }
            Command::EffectClear(targets, effect) => {
                self.take_effects(source, targets, effect.as_deref())
            }
            Command::Advancement {
                targets,
                grant,
                mode,
                name,
                criterion,
            } => {
                let asked = (name.as_deref(), criterion.as_deref());
                self.advancement(source, &targets, grant, mode, asked)
            }
            Command::Recipe {
                targets,
                give,
                recipe,
            } => self.recipe(source, &targets, give, recipe.as_deref()),
            Command::Give(targets, item, count) => self.give(source, &targets, &item, count),
            Command::Clear(targets, filter, limit) => {
                self.clear(source, targets.as_ref(), &filter, limit)
            }
            Command::Kick(targets, reason) => {
                let reason = match reason {
                    Some(reason) => self.message(source, &reason),
                    None => error("multiplayer.disconnect.kicked"),
                };
                let mut count = 0;
                for target in self.players(source, &targets)? {
                    let args = vec![target.name.into(), reason.clone()];
                    self.report(source, translate("commands.kick.success", args));
                    let service = self.services[target.game];
                    self.games[target.game].kick(target.id, reason.clone(), service);
                    count += 1;
                }
                self.settle();
                Ok(count)
            }
            Command::Stop => {
                self.report(source, error("commands.stop.stopping"));
                self.stopping = true;
                Ok(1)
            }
            Command::SaveAll => {
                self.tell(source, error("commands.save.saving"));
                self.save(true);
                for service in self.services {
                    service.save_dirty(usize::MAX);
                }
                self.report(source, error("commands.save.success"));
                Ok(1)
            }
            Command::Ban(targets, reason) => {
                let reason = reason.map(|r| self.message(source, &r));
                self.ban(source, &targets, reason)
            }
            Command::BanIp(target, reason) => {
                let reason = reason.map(|r| self.message(source, &r));
                self.ban_ip(source, &target, reason)
            }
            Command::Pardon(targets) => self.pardon(source, &targets),
            Command::PardonIp(target) => self.pardon_ip(source, &target),
            Command::BanList { players, addresses } => {
                Ok(self.ban_list(source, players, addresses))
            }
            Command::Whitelist(action) => self.whitelist(source, action),
            Command::Op(targets) => self.op(source, &targets, true),
            Command::Deop(targets) => self.op(source, &targets, false),
            Command::SetBlock {
                pos,
                block,
                mode,
                strict,
            } => {
                let pos = containing(source.point(&pos));
                let service = self.services[source.game];
                // `keep` занятую клетку не трогает вовсе, и данные тоже
                let game = &mut self.games[source.game];
                let taken = !self.shared.world.blocks.is_air_state(game.block(pos));
                let placed = game.set_by_command(service, pos, &block, mode, strict);
                let written = !(mode == SetMode::Keep && taken)
                    && block
                        .data
                        .as_ref()
                        .is_some_and(|data| self.apply_block_data(source.game, pos, data));
                if let Err(error) = placed
                    && !written
                {
                    return Err(error);
                }
                let args = vec![number(pos.0), number(pos.1), number(pos.2)];
                self.report(source, translate("commands.setblock.success", args));
                Ok(1)
            }
            Command::Fill {
                from,
                to,
                block,
                mode,
                filter,
                strict,
            } => {
                let corner = |c: Coords| containing(source.point(&c));
                let region = [corner(from), corner(to)];
                let fill = Fill {
                    block,
                    mode,
                    filter,
                    strict,
                };
                let service = self.services[source.game];
                let filled = self.games[source.game].fill_by_command(service, region, &fill)?;
                let (mut count, cells) = filled;
                if let Some(data) = &fill.block.data {
                    // клетка с новыми данными идет в счет, даже если блок в ней не менялся
                    for (pos, counted) in cells {
                        if self.apply_block_data(source.game, pos, data) && !counted {
                            count += 1;
                        }
                    }
                }
                if count == 0 {
                    return Err(error("commands.fill.failed"));
                }
                let args = vec![number(count)];
                self.report(source, translate("commands.fill.success", args));
                Ok(count as i32)
            }
            Command::Entity(command) => self.entity_command(source, command),
            Command::Server(command) => self.server_command(source, command),
            Command::World(command) => self.world_command(source, command),
            Command::Board(command) => self.board_command(source, command),
            Command::SetWorldSpawn(pos, rotation) => {
                self.set_world_spawn(source, pos, rotation)?;
                Ok(1)
            }
        }
    }

    fn game_rule(&mut self, source: &Source, rule: Rule, value: Option<i32>) -> i32 {
        let name = rule.info().name;
        let Some(value) = value else {
            let current = self.shared.rules.get(rule);
            let args = vec![name.into(), rule.show(current).into()];
            self.tell(source, translate("commands.gamerule.query", args));
            return current;
        };
        self.set_rule(rule, value);
        let args = vec![name.into(), rule.show(value).into()];
        self.report(source, translate("commands.gamerule.set", args));
        value
    }

    /// Окно правил игры у операторов (`handleSetGameRule`, `sendGameRuleValues`).
    pub(super) fn run_rule_requests(&mut self) {
        let mut queued = Vec::new();
        for game in &mut self.games {
            queued.append(&mut game.rule_requests);
        }
        for (id, wanted) in queued {
            let Some(source) = self.player_source(id) else {
                continue;
            };
            if source.level < 2 {
                continue;
            }
            if wanted.is_empty() {
                let rules = &self.shared.rules;
                let values = RULES
                    .iter()
                    .map(|info| (info.id, info.rule.show(rules.get(info.rule))));
                self.send_packet(id, play::game_rule_values(values));
            }
            for (name, text) in wanted {
                let rule = Rule::by_id(&name);
                let Some((rule, value)) = rule.and_then(|r| Some((r, r.read(&text)?))) else {
                    continue;
                };
                self.set_rule(rule, value);
                let args = vec![rule.info().name.into(), rule.show(value).into()];
                let packet = play::system_chat(&translate("commands.gamerule.set", args), false);
                for game in &self.games {
                    for player in game.players.values() {
                        if game.permission(player.uuid) > 0 {
                            player.out.packet(packet.clone());
                        }
                    }
                }
            }
        }
    }

    fn send_packet(&self, id: u64, packet: Vec<u8>) {
        if let Some(player) = self.games.iter().find_map(|g| g.players.get(&id)) {
            player.out.packet(packet);
        }
    }

    /// Меняет правило и сообщает клиентам то, что им положено знать (`onGameRuleChanged`).
    pub(super) fn set_rule(&mut self, rule: Rule, value: i32) {
        self.shared.rules.set(rule, value);
        let on = value != 0;
        match rule {
            Rule::ReducedDebugInfo => {
                for game in &self.games {
                    for player in game.players.values() {
                        let event = if on { 22 } else { 23 };
                        player
                            .out
                            .packet(play::entity_event(player.entity_id, event));
                    }
                }
            }
            Rule::LimitedCrafting | Rule::ImmediateRespawn => {
                let event = if rule == Rule::LimitedCrafting {
                    play::LIMITED_CRAFTING
                } else {
                    play::IMMEDIATE_RESPAWN
                };
                let level = if on { 1.0 } else { 0.0 };
                for game in &self.games {
                    game.broadcast(&play::game_event(event, level));
                }
            }
            Rule::AdvanceTime => {
                for clock in 0..self.clocks.len() {
                    self.set_clock(clock);
                }
            }
            _ => {}
        }
    }

    fn difficulty(&mut self, source: &Source, level: Option<u8>) -> Outcome {
        let current = self.shared.difficulty();
        let name = |level: u8| {
            let key = format!("options.difficulty.{}", DIFFICULTIES[usize::from(level)]);
            translate(&key, Vec::new())
        };
        let Some(level) = level else {
            self.tell(
                source,
                translate("commands.difficulty.query", vec![name(current)]),
            );
            return Ok(i32::from(current));
        };
        if level == current {
            return Err(translate("commands.difficulty.failure", vec![name(level)]));
        }
        // в режиме одной жизни сложность всегда высшая
        let held = if self.shared.config.hardcore { 3 } else { level };
        self.shared.difficulty.store(held, Ordering::Relaxed);
        let packet = play::change_difficulty(i32::from(held), false);
        for game in &self.games {
            game.broadcast(&packet);
        }
        self.report(
            source,
            translate("commands.difficulty.success", vec![name(level)]),
        );
        Ok(0)
    }

    fn help(&mut self, source: &Source, asked: Option<&str>, context: &Context) -> Outcome {
        let tree = &self.shared.commands;
        let lines = match asked {
            None => tree.usage(source.level),
            Some(command) => tree
                .help(command, source.level, context)
                .ok_or_else(|| error("commands.help.failed"))?,
        };
        let count = lines.len() as i32;
        for line in lines {
            self.tell(source, Text::literal(format!("/{line}")));
        }
        Ok(count)
    }

    fn list_players(&self, source: &Source, uuids: bool) -> i32 {
        let players = self.roster_found();
        let count = players.len();
        let names = list(players.into_iter().map(|p| {
            if uuids {
                let uuid = format_uuid(p.uuid);
                translate("commands.list.nameAndId", vec![p.name.into(), uuid.into()])
            } else {
                p.name.into()
            }
        }));
        let args = vec![number(count), number(self.shared.config.max_players), names];
        self.tell(source, translate("commands.list.players", args));
        count as i32
    }

    fn whisper(&mut self, source: &Source, targets: &Selector, message: &Message) -> Outcome {
        let targets = self.players(source, targets)?;
        let text = self.message(source, message);
        let count = targets.len() as i32;
        // копия отправленного идет самому исполнителю, если это игрок (`sendChatMessage`)
        let sender = Source {
            viewer: source.player.or(source.viewer),
            ..source.clone()
        };
        for target in targets {
            let args = vec![self.display(&target), text.clone()];
            let sent = translate("commands.message.display.outgoing", args);
            self.send(&sender, sent.colored("gray").italic());
            let args = vec![self.source_name(source), text.clone()];
            let got = translate("commands.message.display.incoming", args);
            let packet = play::system_chat(&got.colored("gray").italic(), false);
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                player.out.packet(packet);
            }
        }
        Ok(count)
    }

    /// Переносит игрока в точку измерения `to`.
    fn move_player(&mut self, player: &Found, to: usize, position: [f64; 3], rotation: (f32, f32)) {
        let service = self.services[player.game];
        match player.mob {
            Some((entity, Other::Mob(_))) => {
                if let Some(mob) = self.games[player.game].take_mob(entity) {
                    self.games[to].put_mob(entity, mob, position, rotation);
                }
                return;
            }
            // дракон по измерениям не ходит
            // прочее ставится заново на новом месте из своей записи
            Some((entity, Other::Object(_))) => {
                if let Some(mut record) = self.games[player.game].discard_object(entity) {
                    if let Tag::Compound(fields) = &mut record {
                        for (name, value) in fields {
                            if name == "Pos" {
                                *value = Tag::List(position.map(Tag::Double).to_vec());
                            }
                        }
                    }
                    self.games[to].raise(&record);
                }
                return;
            }
            Some((entity, Other::Dragon)) => {
                if to == player.game {
                    self.games[to].move_dragon(entity, position, rotation.0);
                }
                return;
            }
            None => {}
        }
        self.games[player.game].wake(player.id, true, service);
        if to == player.game {
            self.games[to].teleport(player.id, position, rotation);
        } else if let Some(taken) = self.games[player.game].take(player.id) {
            self.games[to].arrive(player.id, taken, position, rotation);
        }
    }

    fn game_mode(&mut self, source: &Source, mode: u8, targets: Option<Selector>) -> Outcome {
        let targets = match targets {
            Some(selector) => self.players(source, &selector)?,
            None if source.player.is_some() => self.players(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.player")),
        };
        let mut changed = 0;
        for target in targets {
            if !self.games[target.game].set_game_mode(target.id, mode) {
                continue;
            }
            changed += 1;
            let text = Game::mode_text(mode);
            if source.entity == Some(target.id) {
                let args = vec![text];
                self.report(source, translate("commands.gamemode.success.self", args));
                continue;
            }
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                let told = translate("gameMode.changed", vec![text.clone()]);
                player.out.packet(play::system_chat(&told, false));
            }
            let args = vec![target.name.into(), text];
            self.report(source, translate("commands.gamemode.success.other", args));
        }
        self.settle();
        Ok(changed)
    }

    fn give(
        &mut self,
        source: &Source,
        targets: &Selector,
        item: &ItemInput,
        count: i32,
    ) -> Outcome {
        let targets = self.players(source, targets)?;
        let shared = self.shared;
        let Some(stack) = shared.input_stack(item, 1) else {
            return Ok(0);
        };
        let label = if item.components.is_empty() {
            shared.item_table.label(stack.item)
        } else {
            self.stack_name(Some(&stack))
        };
        let most = shared.item_table.max_stack(&stack).saturating_mul(100);
        if count > most {
            let args = vec![number(most), label];
            let text = translate("commands.give.failed.toomanyitems", args);
            return Ok(self.fail(source, text));
        }
        for target in &targets {
            self.games[target.game].grant_stack(target.id, &stack, count);
        }
        // ваниль и для нескольких берет эту строку, подставляя их число
        let who = match targets.as_slice() {
            [one] => one.name.clone().into(),
            many => number(many.len()),
        };
        let args = vec![number(count), label, who];
        self.report(source, translate("commands.give.success.single", args));
        Ok(targets.len() as i32)
    }

    fn clear(
        &mut self,
        source: &Source,
        targets: Option<&Selector>,
        filter: &ItemFilter,
        limit: Option<i32>,
    ) -> Outcome {
        let targets = match targets {
            Some(selector) => self.players(source, selector)?,
            None if source.player.is_some() => self.players(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.player")),
        };
        let registries = &self.shared.registries;
        let matches = |item: i32| match filter {
            ItemFilter::Any => true,
            ItemFilter::Item(name) => registries.id("item", name) == Ok(item),
            ItemFilter::Tag(name) => registries
                .tag("item", name)
                .is_some_and(|t| t.contains(&item)),
        };
        let mut count = 0;
        for target in &targets {
            count += self.games[target.game].clear_items(target.id, &matches, limit);
        }
        if count == 0 {
            return Err(match targets.as_slice() {
                [one] => translate("clear.failed.single", vec![one.name.clone().into()]),
                many => translate("clear.failed.multiple", vec![number(many.len())]),
            });
        }
        let verb = if limit == Some(0) { "test" } else { "success" };
        let (size, who) = match targets.as_slice() {
            [one] => ("single", one.name.clone().into()),
            many => ("multiple", number(many.len())),
        };
        let key = format!("commands.clear.{verb}.{size}");
        self.report(source, translate(&key, vec![number(count), who]));
        Ok(count)
    }

    fn experience(&mut self, source: &Source, targets: &Selector, action: XpAction) -> Outcome {
        let targets = self.players(source, targets)?;
        let unit = |levels: bool| if levels { "levels" } else { "points" };
        let (verb, amount, levels) = match action {
            XpAction::Query { levels } => {
                let target = &targets[0];
                let Some(player) = self.games[target.game].players.get(&target.id) else {
                    return Ok(0);
                };
                let value = if levels {
                    player.xp.level
                } else {
                    player.xp.points()
                };
                let key = format!("commands.experience.query.{}", unit(levels));
                let args = vec![target.name.clone().into(), number(value)];
                self.tell(source, translate(&key, args));
                return Ok(value);
            }
            XpAction::Add { amount, levels } => {
                for target in &targets {
                    let game = &mut self.games[target.game];
                    if levels {
                        game.give_levels(target.id, amount);
                    } else {
                        game.give_points(target.id, amount);
                    }
                }
                ("add", amount, levels)
            }
            XpAction::Set { amount, levels } => {
                let mut changed = 0;
                for target in &targets {
                    let Some(player) = self.games[target.game].players.get_mut(&target.id) else {
                        continue;
                    };
                    if levels {
                        player.xp.level = amount;
                    } else if amount < player.xp.needed() {
                        player.xp.set_points(amount);
                    } else {
                        continue;
                    }
                    player.xp.sent = None;
                    changed += 1;
                }
                if changed == 0 {
                    return Err(error("commands.experience.set.points.invalid"));
                }
                ("set", amount, levels)
            }
        };
        let mut key = format!("commands.experience.{verb}.{}.success.", unit(levels));
        let args = match targets.as_slice() {
            [one] => {
                key.push_str("single");
                vec![number(amount), one.name.clone().into()]
            }
            many => {
                key.push_str("multiple");
                vec![number(amount), number(many.len())]
            }
        };
        self.report(source, translate(&key, args));
        self.settle();
        Ok(targets.len() as i32)
    }

    fn effect_id(&self, name: &str) -> Result<i32, Text> {
        let unknown = || {
            let args = vec![name.into(), "minecraft:mob_effect".into()];
            translate("argument.resource.not_found", args)
        };
        self.shared.effects.id(name).ok_or_else(unknown)
    }

    fn give_effect(
        &mut self,
        source: &Source,
        targets: &Selector,
        name: &str,
        seconds: Option<i32>,
        mut new: Instance,
    ) -> Outcome {
        let mut targets = self.entities(source, targets)?;
        targets.retain(|t| t.mob.is_none());
        let held = self.shared.effects.get(new.effect);
        let instant = held.is_some_and(|e| e.work.instant());
        // мгновенным секунды идут тиками как есть
        new.duration = match seconds {
            Some(seconds) if instant => seconds,
            Some(INFINITE) => INFINITE,
            Some(seconds) => seconds * 20,
            None if instant => 1,
            None => 600,
        };
        let mut changed = 0;
        for target in &targets {
            if self.games[target.game].add_effect(target.id, new.clone()) {
                changed += 1;
            }
        }
        if changed == 0 {
            return Err(error("commands.effect.give.failed"));
        }
        let shown = number(new.duration / 20);
        let label = effect_label(name);
        let text = match targets.as_slice() {
            [one] => {
                let args = vec![label, one.name.clone().into(), shown];
                translate("commands.effect.give.success.single", args)
            }
            many => {
                let args = vec![label, number(many.len()), shown];
                translate("commands.effect.give.success.multiple", args)
            }
        };
        self.report(source, text);
        Ok(changed)
    }

    fn take_effects(
        &mut self,
        source: &Source,
        targets: Option<Selector>,
        name: Option<&str>,
    ) -> Outcome {
        let targets = match targets {
            Some(selector) => self.entities(source, &selector)?,
            None if source.player.is_some() => self.entities(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.entity")),
        };
        let kind = name.map(|name| self.effect_id(name)).transpose()?;
        let mut changed = 0;
        for target in &targets {
            let game = &mut self.games[target.game];
            let removed = match kind {
                Some(kind) => game.remove_effect(target.id, kind),
                None => game.clear_effects(target.id),
            };
            if removed {
                changed += 1;
            }
        }
        let (what, label) = match name {
            Some(name) => ("specific", Some(effect_label(name))),
            None => ("everything", None),
        };
        if changed == 0 {
            return Err(error(&format!("commands.effect.clear.{what}.failed")));
        }
        let (count, who) = match targets.as_slice() {
            [one] => ("single", one.name.clone().into()),
            many => ("multiple", number(many.len())),
        };
        let args = label.into_iter().chain([who]).collect();
        let key = format!("commands.effect.clear.{what}.success.{count}");
        self.report(source, translate(&key, args));
        Ok(changed)
    }

    fn kill(&mut self, source: &Source, targets: Option<Selector>) -> Outcome {
        let targets = match targets {
            Some(selector) => self.entities(source, &selector)?,
            None if source.player.is_some() => self.entities(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.entity")),
        };
        for target in &targets {
            let service = self.services[target.game];
            let game = &mut self.games[target.game];
            match target.mob {
                Some((entity, Other::Mob(_))) => game.kill_mob(entity, service),
                Some((entity, Other::Dragon)) => game.kill_dragon(entity, service),
                Some((entity, Other::Object(_))) => {
                    game.discard_object(entity);
                }
                None => {
                    game.hurt(target.id, Cause::Kill, f32::MAX, service);
                }
            }
        }
        let text = match targets.as_slice() {
            [one] => {
                let args = vec![self.display(one)];
                translate("commands.kill.success.single", args)
            }
            many => translate("commands.kill.success.multiple", vec![number(many.len())]),
        };
        self.report(source, text);
        self.settle();
        Ok(targets.len() as i32)
    }

    fn summon(
        &mut self,
        source: &Source,
        kind: &str,
        pos: Option<Coords>,
        nbt: Option<Tag>,
    ) -> Outcome {
        let name = Text::translate(format!("entity.{}", kind.replace(':', ".")), Vec::new());
        if kind == "minecraft:player" || kind == "minecraft:fishing_bobber" {
            return Err(translate("entity.not_summonable", vec![name]));
        }
        let position = pos.map_or(source.position, |p| source.point(&p));
        self.summon_at(source.game, kind, position, nbt)?;
        self.report(source, translate("commands.summon.success", vec![name]));
        Ok(1)
    }

    /// `SummonCommand.createEntity`. Номер отдается только у существ.
    fn summon_at(
        &mut self,
        game: usize,
        kind: &str,
        position: [f64; 3],
        nbt: Option<Tag>,
    ) -> Result<Option<i32>, Text> {
        let block = containing(position);
        let inside = (-20_000_000..20_000_000).contains(&block.1)
            && [block.0, block.2]
                .iter()
                .all(|v| (-30_000_000..30_000_000).contains(v));
        if !inside {
            return Err(error("commands.summon.invalidPosition"));
        }
        // номера растут, поэтому созданное отличается от прежних по номеру
        let before = self.shared.entity_id();
        if !self.games[game].summon(kind, position, nbt) {
            return Err(error("commands.summon.failed"));
        }
        let mobs = self.games[game].mobs.keys();
        Ok(mobs.copied().find(|&id| id > before))
    }

    fn teleport(&mut self, source: &Source, teleport: Teleport) -> Outcome {
        let targets = match &teleport {
            Teleport::ToEntity { targets, .. } | Teleport::ToPos { targets, .. } => targets,
        };
        let targets = match targets {
            Some(selector) => self.entities(source, selector)?,
            None if source.entity.is_some() => self.entities(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.entity")),
        };
        let one = targets.first().map(|t| self.display(t));
        let one = one.unwrap_or_else(|| Text::literal(""));
        let many = targets.len();
        match teleport {
            Teleport::ToEntity { destination, .. } => {
                let found = self.entities(source, &destination)?.remove(0);
                for target in &targets {
                    self.move_player(target, found.game, found.position, found.rotation);
                }
                let (key, first) = if many == 1 {
                    ("commands.teleport.success.entity.single", one)
                } else {
                    ("commands.teleport.success.entity.multiple", number(many))
                };
                let name = self.display(&found);
                self.report(source, translate(key, vec![first, name]));
            }
            Teleport::ToPos {
                location,
                rotation,
                facing,
                ..
            } => {
                let position = source.point(&location);
                let block = containing(position);
                let inside = (-20_000_000..20_000_000).contains(&block.1)
                    && [block.0, block.2]
                        .iter()
                        .all(|v| (-30_000_000..30_000_000).contains(v));
                if !inside {
                    return Err(error("commands.teleport.invalidPosition"));
                }
                let turned = rotation.map(|(yaw, pitch)| {
                    (
                        yaw.resolve(f64::from(source.rotation.0)) as f32,
                        pitch.resolve(f64::from(source.rotation.1)) as f32,
                    )
                });
                let looks_at = match facing {
                    None => None,
                    Some(Facing::Pos(at)) => Some(source.point(&at)),
                    Some(Facing::Entity { target, eyes }) => {
                        let found = self.entities(source, &target)?.remove(0);
                        let [x, y, z] = found.position;
                        Some([x, if eyes { y + EYE_HEIGHT } else { y }, z])
                    }
                };
                for target in &targets {
                    let (yaw, pitch) = turned.unwrap_or(target.rotation);
                    let mut facing = (wrap_degrees(yaw), wrap_degrees(pitch));
                    if let Some(at) = looks_at {
                        facing = look(position, at);
                    }
                    self.move_player(target, source.game, position, facing);
                }
                let [x, y, z] = position.map(|v| Text::literal(format!("{v:.6}")));
                let (key, first) = if many == 1 {
                    ("commands.teleport.success.location.single", one)
                } else {
                    ("commands.teleport.success.location.multiple", number(many))
                };
                self.report(source, translate(key, vec![first, x, y, z]));
            }
        }
        Ok(many as i32)
    }

    /// Меняет часы и сообщает о них всем (`ServerClockManager.modifyClock`).
    pub(super) fn set_clock(&mut self, clock: usize) {
        let data = self.clocks[clock];
        for game in &mut self.games {
            game.clocks = self.clocks;
            let advancing = self.shared.rules.on(Rule::AdvanceTime);
            let sent = super::clock::network(game.clock_id(clock), &data, advancing);
            game.broadcast(&play::set_time(game.game_time, &[sent]));
        }
    }

    fn time(&mut self, source: &Source, clock: Option<usize>, action: TimeAction) -> Outcome {
        if action == TimeAction::QueryGametime {
            let game_time = self.games[source.game].game_time;
            self.tell(
                source,
                translate("commands.time.query.gametime", vec![number(game_time)]),
            );
            return Ok(wrap_time(game_time));
        }
        let clock = match clock {
            Some(clock) => clock,
            None => {
                let dimension = self.games[source.game].dimension;
                if dimension.index() == Dimension::NETHER.index() {
                    let args = vec![dimension.id.into()];
                    return Err(translate("commands.time.no_default_clock", args));
                }
                self.games[source.game].clock_index()
            }
        };
        let name = || Text::literal(CLOCK_NAMES[clock]);
        let timelines = &self.shared.timelines;
        let state = &mut self.clocks[clock];
        // пауза и темп возвращают единицу, остальное время на часах
        let action_result = matches!(
            action,
            TimeAction::Pause | TimeAction::Resume | TimeAction::Rate(_)
        )
        .then_some(1);
        let message = match action {
            TimeAction::Set(ticks) => {
                state.total_ticks = i64::from(ticks);
                state.partial_tick = 0.0;
                translate("commands.time.set.absolute", vec![name(), number(ticks)])
            }
            TimeAction::Add(ticks) => {
                state.total_ticks = (state.total_ticks + i64::from(ticks)).max(0);
                let total = number(state.total_ticks);
                translate("commands.time.set.absolute", vec![name(), total])
            }
            TimeAction::Marker(marker) => {
                let Some(total) = timelines.resolve(clock, &marker, state.total_ticks) else {
                    let args = vec![marker.into(), name()];
                    return Err(translate("commands.time.no_time_marker_found", args));
                };
                state.total_ticks = total;
                state.partial_tick = 0.0;
                let args = vec![name(), marker.into()];
                translate("commands.time.set.time_marker", args)
            }
            TimeAction::Pause => {
                state.paused = true;
                translate("commands.time.pause", vec![name()])
            }
            TimeAction::Resume => {
                state.paused = false;
                translate("commands.time.resume", vec![name()])
            }
            TimeAction::Rate(rate) => {
                state.rate = rate;
                let args = vec![name(), java_float(rate).into()];
                translate("commands.time.rate", args)
            }
            TimeAction::QueryTime => {
                let total = state.total_ticks;
                let args = vec![name(), number(total)];
                self.tell(source, translate("commands.time.query.absolute", args));
                return Ok(wrap_time(total));
            }
            TimeAction::QueryTimeline {
                timeline,
                repetition,
            } => {
                let found = timelines.get(&timeline).filter(|t| t.clock == clock);
                let Some(found) = found else {
                    let args = vec![timeline.into(), name()];
                    return Err(translate("commands.time.wrong_timeline_for_clock", args));
                };
                let total = state.total_ticks;
                let (key, value) = if repetition {
                    let count = found.period.map_or(0, |p| total / p);
                    ("commands.time.query.timeline.repetitions", count)
                } else {
                    let current = found.period.map_or(total, |p| total % p);
                    ("commands.time.query.timeline", current)
                };
                let args = vec![timeline.into(), number(value)];
                self.tell(source, translate(key, args));
                return Ok(wrap_time(value));
            }
            TimeAction::QueryGametime => unreachable!("отвечено выше"),
        };
        let total = state.total_ticks;
        self.set_clock(clock);
        self.report(source, message);
        Ok(match action_result {
            Some(result) => result,
            None => wrap_time(total),
        })
    }

    /// Погода Верхнего мира (`MinecraftServer.setWeatherParameters`).
    fn weather(&mut self, source: &Source, sky: Sky, duration: Option<i32>) {
        let overworld = &mut self.games[0];
        // длительности по умолчанию берутся из тех же промежутков, что и при смене погоды
        let mut sample =
            |from: i32, to: i32| from + overworld.random.next_int_bounded(to - from + 1);
        let (data, key) = match sky {
            Sky::Clear => (
                WeatherData {
                    clear_weather_time: duration.unwrap_or_else(|| sample(12_000, 180_000)),
                    rain_time: 0,
                    thunder_time: 0,
                    raining: false,
                    thundering: false,
                },
                "commands.weather.set.clear",
            ),
            Sky::Rain | Sky::Thunder => {
                let thunder = sky == Sky::Thunder;
                let time = duration.unwrap_or_else(|| {
                    if thunder {
                        sample(3_600, 15_600)
                    } else {
                        sample(12_000, 24_000)
                    }
                });
                (
                    WeatherData {
                        clear_weather_time: 0,
                        rain_time: time,
                        thunder_time: time,
                        raining: true,
                        thundering: thunder,
                    },
                    if thunder {
                        "commands.weather.set.thunder"
                    } else {
                        "commands.weather.set.rain"
                    },
                )
            }
        };
        overworld.weather.data = data;
        self.report(source, error(key));
    }

    /// Учетные записи по доводу команды: имя может принадлежать и тому, кто сейчас не в игре.
    fn profiles(
        &mut self,
        source: &Source,
        targets: &Selector,
    ) -> Result<Vec<(u128, String)>, Text> {
        if let Selector::Name(name) = targets {
            let online = self.roster_found();
            let player = online.iter().find(|p| p.name.eq_ignore_ascii_case(name));
            if let Some(p) = player {
                return Ok(vec![(p.uuid, p.name.clone())]);
            }
            // с проверкой учетных записей имя узнается у Mojang, и тик этого ждет, как у ванили
            let config = &self.shared.config;
            let found = if config.online_mode {
                auth::lookup(&config.api_host, name)
                    .ok_or_else(|| error("argument.player.unknown"))?
            } else {
                (offline_uuid(name), name.clone())
            };
            return Ok(vec![found]);
        }
        let found = self.players(source, targets)?;
        Ok(found.into_iter().map(|p| (p.uuid, p.name)).collect())
    }

    /// Выгоняет всех, кто подходит.
    fn kick_all(&mut self, key: &str, matches: impl Fn(&Found, &str) -> bool) {
        for target in self.roster_found() {
            let Some(player) = self.games[target.game].players.get(&target.id) else {
                continue;
            };
            if matches(&target, &player.ip) {
                let service = self.services[target.game];
                self.games[target.game].kick(target.id, error(key), service);
            }
        }
        self.settle();
    }

    fn ban(&mut self, source: &Source, targets: &Selector, reason: Option<Text>) -> Outcome {
        let reason = reason.map(|r| self.shared.language.render(&r));
        let mut banned = 0;
        for (uuid, name) in self.profiles(source, targets)? {
            let ban = Ban::new(&source.name, reason.clone());
            let shown = ban.reason_text();
            let added = {
                let mut access = self.shared.access.lock().expect("списки");
                access.ban(uuid, &name, ban)
            };
            if added {
                banned += 1;
                let args = vec![name.into(), shown];
                self.report(source, translate("commands.ban.success", args));
                self.kick_all("multiplayer.disconnect.banned", |p, _| p.uuid == uuid);
            }
        }
        match banned {
            0 => Err(error("commands.ban.failed")),
            count => Ok(count),
        }
    }

    fn ban_ip(&mut self, source: &Source, target: &str, reason: Option<Text>) -> Outcome {
        let ip = if target.parse::<IpAddr>().is_ok() {
            target.to_string()
        } else {
            let online = self.roster_found();
            let named = online.iter().find(|p| p.name.eq_ignore_ascii_case(target));
            named
                .and_then(|p| self.games[p.game].players.get(&p.id))
                .map(|p| p.ip.clone())
                .ok_or_else(|| error("commands.banip.invalid"))?
        };
        let reason = reason.map(|r| self.shared.language.render(&r));
        let ban = Ban::new(&source.name, reason);
        let shown = ban.reason_text();
        let added = {
            let mut access = self.shared.access.lock().expect("списки");
            access.ban_ip(&ip, ban)
        };
        if !added {
            return Err(error("commands.banip.failed"));
        }
        let args = vec![ip.clone().into(), shown];
        self.report(source, translate("commands.banip.success", args));
        let names: Vec<Text> = self
            .roster_found()
            .into_iter()
            .filter(|f| {
                let player = self.games[f.game].players.get(&f.id);
                player.is_some_and(|p| p.ip == ip)
            })
            .map(|f| f.name.into())
            .collect();
        let count = names.len() as i32;
        if !names.is_empty() {
            let args = vec![number(names.len()), list(names)];
            self.report(source, translate("commands.banip.info", args));
        }
        self.kick_all("multiplayer.disconnect.ip_banned", |_, from| from == ip);
        Ok(count)
    }

    fn pardon(&mut self, source: &Source, targets: &Selector) -> Outcome {
        let mut pardoned = 0;
        for (uuid, name) in self.profiles(source, targets)? {
            let removed = self.shared.access.lock().expect("списки").pardon(uuid);
            if removed {
                pardoned += 1;
                let args = vec![name.into()];
                self.report(source, translate("commands.pardon.success", args));
            }
        }
        match pardoned {
            0 => Err(error("commands.pardon.failed")),
            count => Ok(count),
        }
    }

    fn pardon_ip(&mut self, source: &Source, ip: &str) -> Outcome {
        if ip.parse::<IpAddr>().is_err() {
            return Err(error("commands.pardonip.invalid"));
        }
        if !self.shared.access.lock().expect("списки").pardon_ip(ip) {
            return Err(error("commands.pardonip.failed"));
        }
        let args = vec![ip.to_string().into()];
        self.report(source, translate("commands.pardonip.success", args));
        Ok(1)
    }

    fn ban_list(&mut self, source: &Source, players: bool, addresses: bool) -> i32 {
        let entries: Vec<Text> = {
            let access = self.shared.access.lock().expect("списки");
            let players = players.then(|| access.player_bans()).into_iter().flatten();
            let addresses = addresses
                .then(|| access.address_bans())
                .into_iter()
                .flatten();
            players
                .chain(addresses)
                .map(|(who, ban)| {
                    let args = vec![
                        who.to_string().into(),
                        ban.source.clone().into(),
                        ban.reason_text(),
                    ];
                    translate("commands.banlist.entry", args)
                })
                .collect()
        };
        if entries.is_empty() {
            self.tell(source, error("commands.banlist.none"));
            return 0;
        }
        let count = entries.len() as i32;
        let args = vec![number(entries.len())];
        self.tell(source, translate("commands.banlist.list", args));
        for entry in entries {
            self.tell(source, entry);
        }
        count
    }

    fn whitelist(&mut self, source: &Source, action: Whitelist) -> Outcome {
        let mut result = 1;
        match action {
            Whitelist::On | Whitelist::Off => {
                let on = action == Whitelist::On;
                {
                    let mut access = self.shared.access.lock().expect("списки");
                    if access.enabled == on {
                        return Err(error(if on {
                            "commands.whitelist.alreadyOn"
                        } else {
                            "commands.whitelist.alreadyOff"
                        }));
                    }
                    access.enabled = on;
                }
                self.keep_property("white-list", if on { "true" } else { "false" });
                let key = if on {
                    "commands.whitelist.enabled"
                } else {
                    "commands.whitelist.disabled"
                };
                self.report(source, error(key));
                if on {
                    self.kick_unlisted();
                }
            }
            Whitelist::List => {
                let text = {
                    let access = self.shared.access.lock().expect("списки");
                    let names = access.listed_names();
                    result = names.len() as i32;
                    if names.is_empty() {
                        error("commands.whitelist.none")
                    } else {
                        let args = vec![number(names.len()), names.join(", ").into()];
                        translate("commands.whitelist.list", args)
                    }
                };
                self.tell(source, text);
            }
            Whitelist::Reload => {
                let read = self
                    .shared
                    .access
                    .lock()
                    .expect("списки")
                    .reload_whitelist();
                if let Err(e) = read {
                    eprintln!("{e}");
                }
                self.report(source, error("commands.whitelist.reloaded"));
                self.kick_unlisted();
            }
            Whitelist::Add(targets) => {
                let mut added = 0;
                for (uuid, name) in self.profiles(source, &targets)? {
                    let new = self
                        .shared
                        .access
                        .lock()
                        .expect("списки")
                        .allow(uuid, &name);
                    if new {
                        added += 1;
                        let args = vec![name.into()];
                        self.report(source, translate("commands.whitelist.add.success", args));
                    }
                }
                if added == 0 {
                    return Err(error("commands.whitelist.add.failed"));
                }
                result = added;
            }
            Whitelist::Remove(targets) => {
                let mut removed = 0;
                for (uuid, name) in self.profiles(source, &targets)? {
                    let gone = self.shared.access.lock().expect("списки").disallow(uuid);
                    if gone {
                        removed += 1;
                        let args = vec![name.into()];
                        self.report(source, translate("commands.whitelist.remove.success", args));
                    }
                }
                if removed == 0 {
                    return Err(error("commands.whitelist.remove.failed"));
                }
                result = removed;
                self.kick_unlisted();
            }
        }
        Ok(result)
    }

    /// `kickUnlistedPlayers`: только при `enforce-whitelist`, операторов не щадит.
    fn kick_unlisted(&mut self) {
        let listed: Vec<u128> = {
            let access = self.shared.access.lock().expect("списки");
            if !(access.enabled && access.enforce) {
                return;
            }
            let online = self.roster_found();
            online
                .iter()
                .map(|p| p.uuid)
                .filter(|&uuid| access.listed(uuid))
                .collect()
        };
        self.kick_all("multiplayer.disconnect.not_whitelisted", |p, _| {
            !listed.contains(&p.uuid)
        });
    }

    /// Записывает настройку, измененную командой, чтобы она пережила перезапуск.
    fn keep_property(&self, key: &str, value: &str) {
        let Some(path) = &self.shared.config.properties_file else {
            return;
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            // нечитаемый файл не переписываем, иначе пропадут остальные настройки
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                return;
            }
        };
        if let Err(e) = std::fs::write(path, properties::set(&text, key, value)) {
            eprintln!("{}: {e}", path.display());
        }
    }

    /// `op` и `deop`.
    fn op(&mut self, source: &Source, targets: &Selector, grant: bool) -> Outcome {
        let chosen = self.profiles(source, targets)?;
        let mut changed = 0;
        for (uuid, name) in chosen {
            {
                let mut ops = self.shared.ops.lock().expect("список операторов");
                if ops.contains(uuid) == grant {
                    continue;
                }
                if grant {
                    ops.add(uuid, &name);
                } else {
                    ops.remove(uuid);
                }
            }
            changed += 1;
            let key = if grant {
                "commands.op.success"
            } else {
                "commands.deop.success"
            };
            self.report(source, translate(key, vec![name.into()]));
            for game in &self.games {
                for player in game.players.values().filter(|p| p.uuid == uuid) {
                    game.send_permissions(player);
                }
            }
        }
        if changed > 0 {
            Ok(changed)
        } else if grant {
            Err(error("commands.op.failed"))
        } else {
            Err(error("commands.deop.failed"))
        }
    }

    fn set_world_spawn(
        &mut self,
        source: &Source,
        pos: Option<Coords>,
        rotation: Option<(Coord, Coord)>,
    ) -> Outcome {
        if source.game != 0 {
            return Err("Точка появления пока задается только в Верхнем мире".into());
        }
        let pos = pos.map_or(source.position, |p| source.point(&p));
        let pos = containing(pos);
        // `Level.isInSpawnableBounds`: высота измерения тут не важна
        let flat = -30_000_000..30_000_000;
        if !flat.contains(&pos.0) || !flat.contains(&pos.2) || pos.1.unsigned_abs() >= 20_000_000 {
            return Err(error("argument.pos.outofbounds"));
        }
        let spawn = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1),
            f64::from(pos.2) + 0.5,
        ];
        let (yaw, pitch) = rotation.map_or((0.0, 0.0), |(yaw, pitch)| {
            (
                wrap_degrees(yaw.resolve(f64::from(source.rotation.0)) as f32),
                pitch
                    .resolve(f64::from(source.rotation.1))
                    .clamp(-90.0, 90.0) as f32,
            )
        });
        for game in &mut self.games {
            game.spawn = spawn;
            game.spawn_angle = (yaw, pitch);
        }
        let packet = play::set_default_spawn_position(Dimension::OVERWORLD.id, pos, yaw, pitch);
        for game in &self.games {
            game.broadcast(&packet);
        }
        let args = vec![
            number(pos.0),
            number(pos.1),
            number(pos.2),
            java_float(yaw).into(),
            java_float(pitch).into(),
            Dimension::OVERWORLD.id.into(),
        ];
        self.report(source, translate("commands.setworldspawn.success", args));
        Ok(1)
    }

    pub(super) fn count(&self) {
        let online = self.games.iter().map(Game::player_count).sum();
        self.shared.online.store(online, Ordering::Relaxed);
    }
}

/// Что и как заполняет `/fill`.
struct Fill {
    block: BlockInput,
    mode: FillMode,
    filter: Option<BlockFilter>,
    strict: bool,
}

impl Game<'_> {
    /// Подходит ли блок в клетке под фильтр `fill ... replace`.
    fn matches(&self, state: column_worldgen::blocks::StateId, filter: &BlockFilter) -> bool {
        let data = &self.shared.world.blocks;
        let block = match (filter.block, &filter.tag) {
            (Some(block), _) => data.reg.block_index_of(state) == block,
            (None, Some(tag)) => data.tag(tag).is_ok_and(|t| t[usize::from(state)]),
            (None, None) => true,
        };
        block
            && filter
                .properties
                .iter()
                .all(|(name, value)| data.reg.property(state, name) == Some(value))
    }

    fn check_loaded(&self, service: &ChunkService, pos: Pos) -> Result<(), Text> {
        let vert = self.dimension.vert;
        if !(vert.min_y..vert.min_y + vert.height).contains(&pos.1) {
            return Err(error("argument.pos.outofworld"));
        }
        if service.edit(chunk_of_block(pos), |_| ()).is_none() {
            return Err(error("argument.pos.unloaded"));
        }
        Ok(())
    }

    fn set_by_command(
        &mut self,
        service: &ChunkService,
        pos: Pos,
        block: &BlockInput,
        mode: SetMode,
        strict: bool,
    ) -> Outcome {
        self.check_loaded(service, pos)?;
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            use column_worldgen::features::level::BlockView;
            let air = |view: &column_worldgen::service::EditView| {
                data.is_air_state(view.get(pos.0, pos.1, pos.2))
            };
            if mode == SetMode::Keep && !air(view) {
                return false;
            }
            let mut needed = true;
            if mode == SetMode::Destroy {
                placement::destroy(data, view, pos, random);
                needed = !data.is_air_state(block.state) || !air(view);
            }
            let old = view.get(pos.0, pos.1, pos.2);
            if needed
                && !placement::command_place(
                    data,
                    view,
                    pos,
                    block.state,
                    &block.defined,
                    strict,
                    random,
                )
            {
                return false;
            }
            if !strict {
                placement::command_placed(data, view, pos, old, random);
            }
            true
        });
        let Some((done, mut edited)) = result else {
            return Err(error("argument.pos.unloaded"));
        };
        // без `destroy` команда меняет блок молча, и хранимое пропадает вместе с ним
        if mode != SetMode::Destroy {
            edited.spilled.clear();
        }
        self.publish(edited);
        if done {
            Ok(1)
        } else {
            Err(error("commands.setblock.failed"))
        }
    }

    /// Возвращает число измененных клеток и клетки, куда ставился сам блок команды (с отметкой,
    /// посчитана ли клетка): в них пишутся его данные.
    fn fill_by_command(
        &mut self,
        service: &ChunkService,
        [a, b]: [Pos; 2],
        fill: &Fill,
    ) -> Result<(u32, Vec<(Pos, bool)>), Text> {
        let low = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        let high = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
        self.check_loaded(service, low)?;
        self.check_loaded(service, high)?;
        let span = |from: i32, to: i32| i64::from(to) - i64::from(from) + 1;
        let area = span(low.0, high.0)
            .saturating_mul(span(low.1, high.1))
            .saturating_mul(span(low.2, high.2));
        let limit = i64::from(self.shared.rules.get(Rule::MaxBlockModifications));
        if area > limit {
            let args = vec![number(limit), number(area)];
            return Err(translate("commands.fill.toobig", args));
        }
        // правки идут по чанку за раз: столько служба отдает на изменение
        let mut chunks = Vec::new();
        for z in low.2 >> 4..=high.2 >> 4 {
            for x in low.0 >> 4..=high.0 >> 4 {
                if service.edit((x, z), |_| ()).is_none() {
                    return Err(error("argument.pos.unloaded"));
                }
                chunks.push((x, z));
            }
        }
        let data = &self.shared.world.blocks;
        let mut count = 0;
        let mut cells_for_data = Vec::new();
        let mut placed: Vec<(ChunkPos, Vec<(Pos, column_worldgen::blocks::StateId)>)> = Vec::new();
        for &chunk in &chunks {
            use column_worldgen::features::level::BlockView;
            let cells = (low.2.max(chunk.1 * 16)..=high.2.min(chunk.1 * 16 + 15)).flat_map(|z| {
                (low.1..=high.1).flat_map(move |y| {
                    (low.0.max(chunk.0 * 16)..=high.0.min(chunk.0 * 16 + 15))
                        .map(move |x| (x, y, z))
                })
            });
            let filter = |state| {
                fill.filter
                    .as_ref()
                    .is_none_or(|filter| self.matches(state, filter))
            };
            let mut random = self.random.clone();
            let result = service.edit(chunk, |view| {
                let mut done = Vec::new();
                for pos in cells {
                    let old = view.get(pos.0, pos.1, pos.2);
                    let keep = fill.mode == FillMode::Keep && !data.is_air_state(old);
                    if keep || !filter(old) {
                        continue;
                    }
                    let destroyed = fill.mode == FillMode::Destroy
                        && placement::destroy(data, view, pos, &mut random).is_some();
                    let edge = [
                        (pos.0, low.0, high.0),
                        (pos.1, low.1, high.1),
                        (pos.2, low.2, high.2),
                    ]
                    .iter()
                    .any(|&(v, from, to)| v == from || v == to);
                    let block = match fill.mode {
                        FillMode::Outline if !edge => None,
                        FillMode::Hollow if !edge => Some((data.air, &[][..])),
                        _ => Some((fill.block.state, &fill.block.defined[..])),
                    };
                    let changed = block.is_some_and(|(state, defined)| {
                        placement::command_place(
                            data,
                            view,
                            pos,
                            state,
                            defined,
                            fill.strict,
                            &mut random,
                        )
                    });
                    if changed || destroyed {
                        count += 1;
                    }
                    let own = matches!(block, Some((state, _)) if state == fill.block.state);
                    if own && fill.block.data.is_some() {
                        cells_for_data.push((pos, changed || destroyed));
                    }
                    if changed && !fill.strict {
                        done.push((pos, old));
                    }
                }
                done
            });
            self.random = random;
            let Some((done, mut edited)) = result else {
                return Err(error("argument.pos.unloaded"));
            };
            if fill.mode != FillMode::Destroy {
                edited.spilled.clear();
            }
            self.publish(edited);
            placed.push((chunk, done));
        }
        // соседи узнают о новых блоках, когда поставлены все
        for (chunk, done) in placed {
            if done.is_empty() {
                continue;
            }
            let random = &mut self.random;
            let result = service.edit(chunk, |view| {
                for (pos, old) in done {
                    placement::command_placed(data, view, pos, old, random);
                }
            });
            if let Some(((), edited)) = result {
                self.publish(edited);
            }
        }
        Ok((count, cells_for_data))
    }
}
