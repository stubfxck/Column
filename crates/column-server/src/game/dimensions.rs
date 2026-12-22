//! Три измерения под одним тиком: у каждого свой [`Game`] и своя служба чанков, занятые тикают в
//! своих потоках. Здесь то, что у них общее: вход и выход игроков, чат, переходы через порталы,
//! сведения о мире и автосохранение.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use column_protocol::clientbound::play;
use column_storage::LevelInfo;
use column_worldgen::dimension::Dimension;
use column_worldgen::service::{ChunkService, ChunkStore};

use super::travel::Journey;
use super::{AUTOSAVE_EVERY, Game, spawn};
use crate::connection::{Event, Joined};
use crate::{Saved, Shared};

const TICK: Duration = Duration::from_millis(50);

struct Dimensions<'a, 's> {
    shared: &'a Shared,
    saved: Option<&'a Saved>,
    /// В порядке [`Dimension::ALL`].
    services: [&'a ChunkService<'s>; 3],
    games: [Game<'a>; 3],
    /// Игроки на пути через порталы.
    journeys: Vec<Journey>,
}

impl Dimensions<'_, '_> {
    /// Работает, пока не придет `Event::Shutdown`.
    fn run(&mut self, events: &Receiver<Event>) {
        for (game, service) in self.games.iter().zip(self.services) {
            game.start(service);
        }
        let mut next = Instant::now() + TICK;
        loop {
            loop {
                let now = Instant::now();
                if now >= next {
                    break;
                }
                match events.recv_timeout(next - now) {
                    Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(event) => self.handle(event),
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
            self.tick();
            next += TICK;
            // После долгой задержки пропущенные тики не догоняются.
            if Instant::now() > next + TICK * 10 {
                next = Instant::now();
            }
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
                    self.games[at].leave(id);
                }
            }
            Event::Shutdown => {}
        }
        self.settle();
    }

    fn join(&mut self, joined: Joined) {
        // Повторный вход под тем же именем вытесняет прежнее соединение.
        let same = self
            .games
            .iter()
            .enumerate()
            .find_map(|(at, g)| Some((at, g.player_by_uuid(joined.uuid)?)));
        if let Some((at, old)) = same {
            self.games[at].kick(old, "Вход с другого места");
            self.settle();
        }
        let id = joined.id;
        let others: Vec<(u128, String)> = self.games.iter().flat_map(Game::roster).collect();
        self.games[0].join(joined, &others);
        let Some((uuid, name)) = self.games[0].identity(id) else {
            return;
        };
        let entry = play::player_info_add(&[Game::info(uuid, &name)]);
        for game in &self.games {
            game.broadcast_except(id, &entry);
        }
        self.games[0].announce(&format!("{name} заходит на сервер"));
        self.count();
    }

    /// Рассылает всем измерениям то, что одно из них хочет сказать всему серверу.
    fn settle(&mut self) {
        let mut said = Vec::new();
        for game in &mut self.games {
            said.append(&mut game.outgoing);
        }
        for packet in &said {
            for game in &self.games {
                game.broadcast(packet);
            }
        }
        self.count();
    }

    fn count(&self) {
        let online = self.games.iter().map(Game::player_count).sum();
        self.shared.online.store(online, Ordering::Relaxed);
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
        self.tick_games();
        self.settle();
        self.travel();
        if self.games[0].game_time() % AUTOSAVE_EVERY == 0 {
            self.save();
        }
    }

    /// Переводит тех, для кого измерение назначения уже готово.
    fn travel(&mut self) {
        for game in &mut self.games {
            self.journeys.append(&mut game.portal_entries());
        }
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
                        self.games[to].receive(journey.id, player, exit);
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
    fn save(&mut self) {
        if let Some(saved) = self.saved
            && let Err(e) = saved.dir.save_level(&self.games[0].level())
        {
            eprintln!("сведения о мире не сохранены: {e}");
        }
        for game in &mut self.games {
            game.save_portals();
        }
    }

    /// Дописывает то, что держится только в памяти тика; возвращает сведения о мире.
    fn close(&mut self) -> LevelInfo {
        for (game, service) in self.games.iter_mut().zip(self.services) {
            game.settle_falling(service);
            game.save_portals();
            service.close();
        }
        self.games[0].level()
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
    let threads = shared.config.threads;
    overworld.serve_stored(threads, store(0), |overworld| {
        nether.serve_stored(threads, store(1), |nether| {
            end.serve_stored(threads, store(2), |end| {
                let services = [overworld, nether, end];
                let (x, y, z) = level
                    .spawn
                    .unwrap_or_else(|| spawn::initial(shared, overworld));
                let games = std::array::from_fn(|at| {
                    let dimension = Dimension::ALL[at];
                    Game::new(shared, dimension, saved, &level, (x, y, z))
                });
                let mut dimensions = Dimensions {
                    shared,
                    saved,
                    services,
                    games,
                    journeys: Vec::new(),
                };
                dimensions.run(events);
                dimensions.close()
            })
        })
    })
}
