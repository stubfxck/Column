//! Три измерения под одним тиком: у каждого свой [`Game`] и своя служба чанков, занятые тикают в
//! своих потоках. Здесь то, что у них общее: вход и выход игроков, чат, переходы через порталы,
//! сведения о мире и автосохранение.

use crate::tuning::{self, Tuning};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_storage::{ClockData, LevelInfo};
use column_worldgen::dimension::Dimension;
use column_worldgen::nbt::Tag;
use column_worldgen::service::{ChunkService, ChunkStore, serve_together};

use super::commands::Spreading;
use super::commands::queue::Queue;
use super::commands::Waiting;
use super::search::Searches;
use super::tickrate::TickRate;
use super::clock;
use super::travel::{Journey, Shipment};
use super::waypoints::Waypoints;
use super::{AUTOSAVE_EVERY, Game, playerdata, spawn};
use crate::connection::{Event, Joined};
use crate::datapacks::Repository;
use crate::functions::{Library, Schedule};
use crate::profile::{self, Lap};
use crate::rules::Rule;
use crate::{Saved, Shared};

const TICK: Duration = Duration::from_millis(50);

const PORTAL_TICKET: i32 = 300;

pub(super) struct Dimensions<'a, 's> {
    pub(super) shared: &'a Shared,
    pub(super) saved: Option<&'a Saved>,
    /// В порядке [`Dimension::ALL`].
    pub(super) services: [&'a ChunkService<'s>; 3],
    pub(super) games: [Game<'a>; 3],
    /// Часы мира, измерения получают их копии.
    pub(super) clocks: [ClockData; 2],
    /// Игроки на пути через порталы.
    journeys: Vec<Journey>,
    /// Вещи и существа на том же пути.
    cargo: Vec<Shipment>,
    /// Билеты порталов: чанки у выхода и сколько тиков их еще держать.
    lingering: Vec<(Journey, i32)>,
    /// Команда `stop` уже получена.
    pub(super) stopping: bool,
    /// Файл настроек ядра.
    tuning_file: tuning::Watched,
    /// Темп тиков (`tick`).
    pub(super) rate: TickRate,
    /// `spreadplayers`, ждущие загрузки чанков.
    pub(super) spreading: Vec<Spreading>,
    /// Только что выполненная команда доложит об итоге позже.
    pub(super) deferred: bool,
    /// Очередь команд и то, что они вызывают.
    pub(super) queue: Queue,
    pub(super) packs: Repository,
    pub(super) library: Library,
    pub(super) schedule: Schedule,
    /// Функции перечитаны: на следующем тике идет тег `load`.
    pub(super) reloaded: bool,
    /// Долгие поиски по миру и команды, ждущие их ответа.
    pub(super) searches: Searches,
    pub(super) waypoints: Waypoints,
    pub(super) waiting: Vec<Waiting>,
}

impl Dimensions<'_, '_> {
    /// Работает, пока не придет `Event::Shutdown`.
    fn run(&mut self, events: &Receiver<Event>) {
        for (game, service) in self.games.iter().zip(self.services) {
            game.start(service);
        }
        let profiling = self.shared.pulse.is_some();
        if let Some(pulse) = &self.shared.pulse {
            pulse.beat("старт");
        }
        let mut next = Instant::now() + self.rate.period();
        let mut summary = Instant::now() + profile::SUMMARY;
        let mut late = Duration::ZERO;
        while !self.stopping {
            let (hurry, report) = self.rate.hurry();
            if let Some(report) = report {
                self.sprint_over(report);
            }
            // в рывке тики идут подряд, между ними разбирается только уже пришедшее
            if hurry {
                next = Instant::now();
            }
            loop {
                let now = Instant::now();
                if (now >= next && !hurry) || self.stopping {
                    break;
                }
                match events.recv_timeout(next.saturating_duration_since(now)) {
                    Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(event) => {
                        let what = match &event {
                            Event::Join(_) => "вход игрока",
                            Event::Play(..) => "пакет игрока",
                            Event::Left(_) => "выход игрока",
                            Event::Console(_) => "команда консоли",
                            Event::Remote(..) => "команда по RCON",
                            Event::Roster(_) => "запрос query",
                            Event::Shutdown => "остановка",
                        };
                        let started = Instant::now();
                        self.handle(event);
                        let spent = started.elapsed();
                        if profiling && spent >= profile::SLOW {
                            let spent = spent.as_secs_f64() * 1000.0;
                            eprintln!("[профиль] {what}: {spent:.1} мс");
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
            late = late.max(Instant::now().saturating_duration_since(next));
            let started = Instant::now();
            self.tick();
            self.rate.end(started);
            next += self.rate.period();
            if profiling && Instant::now() >= summary {
                self.print_summary(std::mem::take(&mut late));
                summary = Instant::now() + profile::SUMMARY;
            }
            // После долгой задержки пропущенные тики не догоняются.
            if Instant::now() > next + TICK * 10 {
                next = Instant::now();
            }
        }
    }

    /// Сводка замеров за прошедшие секунды; пустой сервер молчит.
    fn print_summary(&mut self, late: Duration) {
        let mut lines = Vec::new();
        for (game, service) in self.games.iter_mut().zip(self.services) {
            let load = service.take_load();
            lines.extend(game.meter.summary(game.dimension.id, &load));
        }
        let mut clients = Vec::new();
        for game in &self.games {
            clients.extend(game.players.values().map(|p| {
                let (waiting, rate) = p.tracker.backlog();
                format!("{}: не отправлено {waiting}, берет {rate:.1} в тик", p.name)
            }));
        }
        if clients.is_empty() && lines.is_empty() {
            return;
        }
        eprintln!(
            "[профиль] память {} МБ, тик начинался позже срока до {:.0} мс; {}",
            profile::resident_mb().unwrap_or(0),
            late.as_secs_f64() * 1000.0,
            clients.join("; "),
        );
        for line in lines {
            eprintln!("{line}");
        }
    }

    /// Измерение, в котором сейчас игрок соединения `id`.
    fn home(&self, id: u64) -> Option<usize> {
        self.games.iter().position(|g| g.has_player(id))
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Join(joined) => self.join(joined),
            Event::Play(id, packet) => {
                if let Some(at) = self.home(id) {
                    self.games[at].packet(id, packet, self.services[at]);
                }
            }
            Event::Left(id) => {
                if let Some(at) = self.home(id) {
                    self.games[at].leave(id, self.services[at]);
                }
            }
            Event::Console(line) => self.console_command(&line),
            Event::Remote(line, reply) => {
                let _ = reply.send(self.remote_command(&line));
            }
            Event::Roster(reply) => {
                let names = self
                    .games
                    .iter()
                    .flat_map(|g| g.players.values().map(|p| p.name.clone()));
                let _ = reply.send(names.collect());
            }
            Event::Shutdown => {}
        }
        self.settle();
        self.run_commands();
        self.run_suggestions();
        self.run_command_blocks();
        self.run_rule_requests();
        self.respawn();
    }

    /// Отправляет домой тех, кто возрождается или досмотрел титры.
    fn respawn(&mut self) {
        for game in &mut self.games {
            for id in std::mem::take(&mut game.respawns) {
                self.journeys.extend(game.go_home(id));
            }
        }
    }

    fn join(&mut self, joined: Joined) {
        // Повторный вход под тем же именем вытесняет прежнее соединение.
        let same = self
            .games
            .iter()
            .enumerate()
            .find_map(|(at, g)| Some((at, g.player_by_uuid(joined.uuid)?)));
        if let Some((at, old)) = same {
            self.games[at].kick(old, "Вход с другого места", self.services[at]);
            self.settle();
        }
        let id = joined.id;
        let others: Vec<_> = self.games.iter().flat_map(Game::roster).collect();
        let saved = self.load_player(joined.uuid);
        // игрок возвращается в измерение, из которого вышел
        let at = saved
            .as_deref()
            .and_then(playerdata::dimension)
            .and_then(|name| Dimension::ALL.iter().position(|d| d.id == name))
            .unwrap_or(0);
        self.games[at].join(joined, &others, saved);
        self.games[at].send_boards(id);
        let Some((uuid, name, mode)) = self.games[at].identity(id) else {
            return;
        };
        let profiles = self.shared.profiles.lock().expect("профили");
        let entry = play::player_info_add(&[Game::info(uuid, &name, mode, &profiles)]);
        drop(profiles);
        for game in &self.games {
            game.broadcast_except(id, &entry);
        }
        let shown = self.games[at].team_name(&name, Text::literal(name.clone()));
        let joined = Text::translate("multiplayer.player.joined", vec![shown]);
        self.games[at].announce(&joined.colored("yellow"));
        self.count();
    }

    fn load_player(&self, uuid: u128) -> Option<Arc<Tag>> {
        match self.saved?.dir.player(uuid) {
            Ok(data) => data.map(Arc::new),
            Err(e) => {
                eprintln!("данные игрока не прочитаны: {e}");
                None
            }
        }
    }

    /// Рассылает всем измерениям то, что одно из них хочет сказать всему серверу.
    pub(super) fn settle(&mut self) {
        let mut said = Vec::new();
        for game in &mut self.games {
            said.append(&mut game.outgoing);
        }
        for packet in &said {
            for game in &self.games {
                game.broadcast(packet);
            }
        }
        let mut notices = Vec::new();
        for game in &mut self.games {
            notices.append(&mut game.notices);
        }
        for (audience, packet) in &notices {
            for game in &self.games {
                game.notify(audience, packet);
            }
        }
        let board = self.shared.scoreboard.lock().expect("табло").take_packets();
        for packet in &board {
            for game in &self.games {
                game.broadcast(packet);
            }
        }
        let bars = self.shared.bossbars.lock().expect("боссбары").take_packets();
        for (uuid, packet) in &bars {
            for game in &self.games {
                game.send_to_player(*uuid, packet);
            }
        }
        for at in 0..self.games.len() {
            for (event, pos) in std::mem::take(&mut self.games[at].heard) {
                for (other, game) in self.games.iter().enumerate() {
                    game.hear(event, pos, at == other);
                }
            }
        }
        self.count();
    }

    /// Измерения не трогают друг друга в свой тик, поэтому занятые тикают одновременно. Первое из
    /// них идет в этом потоке: пока играют в одном мире, потоки не заводятся.
    fn tick_games(&mut self) {
        let games = &mut self.games;
        let services = self.services;
        std::thread::scope(|scope| {
            let mut own = None;
            for (game, service) in games.iter_mut().zip(services) {
                if game.idle() {
                    game.tick(service);
                } else if own.is_none() {
                    own = Some((game, service));
                } else {
                    scope.spawn(move || game.tick(service));
                }
            }
            if let Some((game, service)) = own {
                game.tick(service);
            }
        });
    }

    fn tick(&mut self) {
        let shared = self.shared;
        let mut lap = Lap::start(shared.pulse.as_deref());
        let running = self.rate.begin();
        if running && shared.rules.on(Rule::AdvanceTime) {
            for clock in &mut self.clocks {
                clock::advance(clock);
            }
        }
        if running {
            // порядок ванили: функции тегов, ход времени, отложенные вызовы, сам мир
            self.run_tick_functions();
            for game in &mut self.games {
                game.game_time += 1;
            }
            self.run_scheduled();
        }
        let pace = (self.rate.rate(), self.rate.frozen(), self.rate.steps());
        for game in &mut self.games {
            game.clocks = self.clocks;
            game.running = running;
            game.pace = pace;
        }
        // раз в секунду: не поменялись ли настройки
        if self.games[0].ticks % 20 == 0
            && let Some(tuning) = self.tuning_file.changed()
        {
            apply_tuning(&mut self.games, tuning);
            println!("настройки ядра перечитаны, режим {}", tuning.mode.name());
        }
        self.tick_games();
        lap.mark("измерения");
        self.run_command_blocks();
        self.follow_cameras();
        self.continue_spreading();
        self.finish_searches();
        self.skip_night();
        self.settle();
        lap.mark("рассылка");
        self.travel();
        lap.mark("порталы");
        self.update_waypoints();
        if self.games[0].ticks % AUTOSAVE_EVERY == 0 {
            self.save(self.shared.autosave.load(Ordering::Relaxed));
            lap.mark("сохранение");
        }
        lap.finish(|| "тик сервера".into());
    }

    /// Ночь проспана: общие часы переходят к утру (`moveToTimeMarker`).
    fn skip_night(&mut self) {
        if !std::mem::take(&mut self.games[0].night_skipped)
            || !self.shared.rules.on(Rule::AdvanceTime)
        {
            return;
        }
        let clock = self.games[0].clock_index();
        let state = &mut self.clocks[clock];
        let marker = "minecraft:wake_up_from_sleep";
        let timelines = &self.shared.timelines;
        if let Some(total) = timelines.resolve(clock, marker, state.total_ticks) {
            state.total_ticks = total;
            state.partial_tick = 0.0;
            self.set_clock(clock);
        }
    }

    /// Переносит вещи и существ, для которых выход уже готов.
    fn ship(&mut self) {
        for (journey, ticks) in &mut self.lingering {
            *ticks -= 1;
            if *ticks <= 0 {
                self.games[journey.to].release(journey);
            }
        }
        self.lingering.retain(|&(_, ticks)| ticks > 0);
        for mut shipment in std::mem::take(&mut self.cargo) {
            let (from, to) = (shipment.journey.from, shipment.journey.to);
            if !self.games[to].prepare(&mut shipment.journey) {
                self.cargo.push(shipment);
                continue;
            }
            match self.games[to].exit(&mut shipment.journey, self.services[to]) {
                Some(exit) => {
                    self.games[to].unship(shipment.record, &exit);
                    // `TicketType.PORTAL`: выход живет еще 15 секунд и без игроков
                    self.lingering.push((shipment.journey, PORTAL_TICKET));
                }
                None if shipment.journey.holds_nothing() => self.cargo.push(shipment),
                None => {
                    self.games[from].raise(&shipment.record);
                    self.games[to].release(&mut shipment.journey);
                }
            }
        }
    }

    /// Переводит тех, для кого измерение назначения уже готово.
    fn travel(&mut self) {
        for game in &mut self.games {
            self.journeys.append(&mut game.portal_entries());
            self.cargo.append(&mut game.portal_cargo());
        }
        self.ship();
        let mut waiting = Vec::new();
        for mut journey in std::mem::take(&mut self.journeys) {
            let (from, to) = (journey.from, journey.to);
            if !self.games[from].has_player(journey.id) {
                self.games[to].release(&mut journey);
                continue;
            }
            if !self.games[to].prepare(&mut journey) {
                waiting.push(journey);
                continue;
            }
            match self.games[to].exit(&mut journey, self.services[to]) {
                Some(exit) => {
                    if let Some(player) = self.games[from].take(journey.id) {
                        self.games[to].arrive_from(&journey, player, exit);
                    }
                    // теперь чанки держит сам игрок
                    self.games[to].release(&mut journey);
                }
                None if journey.holds_nothing() => waiting.push(journey),
                None => {
                    self.games[from].stay(journey.id);
                    self.games[to].release(&mut journey);
                }
            }
        }
        self.journeys = waiting;
    }

    /// Сведения о мире и порталы; чанки пишутся порциями самими измерениями.
    /// Сведения о мире и игроки пишутся всегда, сам мир только при `world`.
    pub(super) fn save(&mut self, world: bool) {
        if let Some(saved) = self.saved {
            let level = saved.dir.save_level(&self.games[0].level());
            if let Err(e) =
                level.and_then(|()| saved.dir.save_game_rules(self.shared.rules.saved()))
            {
                eprintln!("сведения о мире не сохранены: {e}");
            }
            self.save_boards();
        }
        self.save_schedule();
        for game in &mut self.games {
            if world {
                game.save_points();
                game.save_entities();
                game.save_fight();
                game.save_border();
                game.save_forced();
            }
            game.write_players();
        }
    }

    /// Наборы данных мира, их функции и отложенные вызовы.
    fn load_packs(&mut self) {
        let dir = self.saved.map(|s| &s.dir);
        let lists = dir.and_then(|dir| {
            dir.data_packs()
                .inspect_err(|e| eprintln!("порядок наборов данных не прочитан: {e}"))
                .ok()
        });
        let (enabled, disabled) = lists.unwrap_or_default();
        let world = self.shared.config.world_dir.clone();
        self.packs = Repository::open(world, enabled, disabled);
        self.load_library();
        match dir.map(|dir| dir.world_data("scheduled_events")) {
            Some(Ok(Some(data))) => self.schedule = Schedule::load(&data),
            Some(Err(e)) => eprintln!("отложенные вызовы не прочитаны: {e}"),
            _ => {}
        }
    }

    /// Отложенные вызовы пишутся, когда менялись.
    fn save_schedule(&mut self) {
        if let Some(saved) = self.saved
            && std::mem::take(&mut self.schedule.changed)
            && let Err(e) = saved
                .dir
                .save_world_data("scheduled_events", self.schedule.save())
        {
            eprintln!("отложенные вызовы не сохранены: {e}");
        }
    }

    /// Табло, боссбары и хранилище команд пишутся, когда менялись.
    fn save_boards(&self) {
        let Some(saved) = self.saved else {
            return;
        };
        let scores = self.shared.scoreboard.lock().expect("табло").save_if_changed();
        let bars = self.shared.bossbars.lock().expect("боссбары").save_if_changed();
        for (name, data) in [("scoreboard", scores), ("custom_boss_events", bars)] {
            if let Some(data) = data
                && let Err(e) = saved.dir.save_world_data(name, data)
            {
                eprintln!("{name} не сохранен: {e}");
            }
        }
        self.shared.maps.lock().expect("карты").save(&saved.dir);
        let changed = self.shared.storage.lock().expect("хранилище").take_changed();
        for (space, data) in changed {
            if let Err(e) = saved.dir.save_namespace_data(&space, "command_storage", data) {
                eprintln!("хранилище {space} не сохранено: {e}");
            }
        }
    }

    /// Дописывает то, что держится только в памяти тика; возвращает сведения о мире.
    fn close(&mut self) -> LevelInfo {
        // остановка отпускает всех; счет выхода пишется раньше, чем табло
        for game in &mut self.games {
            game.count_leaving();
        }
        self.save_boards();
        self.save_schedule();
        // не дошедшие до выхода возвращаются, чтобы записаться там, откуда вышли
        for shipment in std::mem::take(&mut self.cargo) {
            self.games[shipment.journey.from].raise(&shipment.record);
        }
        for (game, service) in self.games.iter_mut().zip(self.services) {
            game.settle_falling(service);
            game.flush_furnaces(None, service);
            game.flush_stands(None, service);
            game.flush_campfires(None, service);
            game.flush_hives(None, service);
            game.flush_spawners(None, service);
            game.save_points();
            game.save_entities();
            game.save_fight();
            game.save_border();
            game.save_forced();
            game.write_players();
            service.close();
        }
        self.games[0].level()
    }
}

fn apply_tuning(games: &mut [Game], tuning: Tuning) {
    for game in games {
        game.tuning = tuning;
    }
}

/// Отдельная функция, чтобы службы генерации жили ровно столько, сколько тик-цикл. Возвращает
/// сведения о мире на момент остановки; измененные чанки уже отданы хранилищу.
pub fn run(
    shared: &Shared,
    events: &Receiver<Event>,
    saved: Option<&Saved>,
    level: LevelInfo,
) -> LevelInfo {
    let [overworld, nether, end] = Dimension::ALL.map(|d| shared.world.pipeline(d));
    let store = |at: usize| saved.map(|s| &s.stores[at] as &dyn ChunkStore);
    let lanes = [
        (&overworld, store(0)),
        (&nether, store(1)),
        (&end, store(2)),
    ];
    serve_together(shared.config.threads, lanes, |services| {
        // поток поисков живет внутри: он занимает миры только пока идет тик-цикл
        std::thread::scope(|scope| {
            let [overworld, ..] = services;
            let (x, y, z) = level
                .spawn
                .unwrap_or_else(|| spawn::initial(shared, overworld));
            let mut games = std::array::from_fn(|at| {
                let dimension = Dimension::ALL[at];
                Game::new(shared, dimension, saved, &level, (x, y, z))
            });
            let (tuning_file, tuning) = tuning::Watched::open(shared.config.tuning_file.clone());
            apply_tuning(&mut games, tuning);
            if shared.config.tuning_file.is_some() {
                println!("режим ядра: {}", tuning.mode.name());
            }
            let mut dimensions = Dimensions {
                shared,
                saved,
                services,
                games,
                clocks: level.clocks,
                journeys: Vec::new(),
                cargo: Vec::new(),
                lingering: Vec::new(),
                stopping: false,
                tuning_file,
                rate: TickRate::default(),
                spreading: Vec::new(),
                deferred: false,
                queue: Queue::default(),
                packs: Repository::default(),
                library: Library::default(),
                schedule: Schedule::default(),
                reloaded: false,
                searches: Searches::start(scope, shared, saved),
                waypoints: Waypoints::default(),
                waiting: Vec::new(),
            };
            dimensions.load_packs();
            dimensions.run(events);
            dimensions.close()
        })
    })
}
