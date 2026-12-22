//! Тик-цикл: игроки, их чанки и движение, выгрузка и сохранение мира. Все изменяемое состояние
//! сервера живет в этом потоке.

mod actions;
mod entities;
mod falling;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use column_protocol::clientbound::play;
use column_protocol::serverbound::Play;
use column_storage::LevelInfo;
use column_worldgen::biome_source::obfuscate_seed;
use column_worldgen::features::level::Heightmap;
use column_worldgen::fxhash::{FxBuild, FxHashMap};
use column_worldgen::random::LegacyRandom;
use column_worldgen::service::{ChunkPos, ChunkService, ChunkStore, FullChunk};

use crate::chunk::CachedChunk;
use crate::connection::{Event, Joined, Outbox};
use crate::placement;
use crate::tracking::Tracker;
use crate::world::VERTICAL;
use crate::{Saved, Shared};

const TICK: Duration = Duration::from_millis(50);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const DIMENSION: &str = "minecraft:overworld";
const CREATIVE: u8 = 1;
/// Флаги способностей творческого режима: неуязвимость, можно летать, мгновенная постройка.
const CREATIVE_ABILITIES: u8 = 0x0D;
/// Дальше этого от начала координат клиента не пускаем (граница мира ванили).
const MAX_COORDINATE: f64 = 3.0e7;
/// Ненужные чанки проверяются раз в секунду и выгружаются через полминуты без дела.
const UNLOAD_EVERY: i64 = 20;
const UNLOAD_GRACE: u32 = 30;
/// Автосохранение раз в пять минут, как в ванили, порциями по тикам.
const AUTOSAVE_EVERY: i64 = 6000;
const AUTOSAVE_PER_TICK: usize = 16;

/// Чанк, нужный хотя бы одному игроку.
#[derive(Default)]
struct Slot {
    /// Сколько раз чанк нужен игрокам: сам или как сосед видимого.
    users: u32,
    chunk: Option<Arc<CachedChunk>>,
}

/// Чанки 3x3 вокруг `(x, z)`.
fn around((x, z): ChunkPos) -> impl Iterator<Item = ChunkPos> {
    (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
}

/// Чанк построен окончательно: его постобработка прошла. Только такой виден клиенту.
fn finished(slots: &FxHashMap<ChunkPos, Slot>, pos: ChunkPos) -> bool {
    slots
        .get(&pos)
        .and_then(|s| s.chunk.as_ref())
        .is_some_and(|c| !c.marked())
}

/// Можно ли тикать чанк: он достроен, и все соседи на месте.
fn ticking(slots: &FxHashMap<ChunkPos, Slot>, pos: ChunkPos) -> bool {
    finished(slots, pos) && around(pos).all(|p| slots.get(&p).is_some_and(|s| s.chunk.is_some()))
}

/// Видимый чанк держит и соседей: без них не пройти постобработку и тики.
fn hold(slots: &mut FxHashMap<ChunkPos, Slot>, dirty: &mut Vec<ChunkPos>, pos: ChunkPos) {
    for p in around(pos) {
        let slot = slots.entry(p).or_default();
        slot.users += 1;
        if slot.users == 1 {
            dirty.push(p);
        }
    }
}

fn unhold(slots: &mut FxHashMap<ChunkPos, Slot>, dirty: &mut Vec<ChunkPos>, pos: ChunkPos) {
    for p in around(pos) {
        if let Some(slot) = slots.get_mut(&p) {
            slot.users -= 1;
            if slot.users == 0 {
                dirty.push(p);
            }
        }
    }
}

struct Player {
    name: String,
    uuid: u128,
    entity_id: i32,
    out: Outbox,
    position: [f64; 3],
    rotation: (f32, f32),
    tracker: Tracker,
    view_distance: i32,
    /// Номер перемещения, которое клиент еще не подтвердил: до того его движения не принимаются.
    teleport: Option<i32>,
    keep_alive_at: Instant,
    keep_alive_pending: Option<i64>,
    /// Инвентарь в номерах `InventoryMenu`: номер предмета и количество.
    inventory: [Option<(i32, i32)>; 46],
    /// Выбранная ячейка пояса, 0..9.
    held: usize,
    sneaking: bool,
    sprinting: bool,
    flying: bool,
    on_ground: bool,
    /// Видимые слои скина и ведущая рука из настроек клиента.
    skin_parts: u8,
    main_hand: i32,
    /// Кто этого игрока видит и что им о нем разослано.
    watchers: BTreeSet<u64>,
    sent: entities::Sent,
}

/// Зерно случайных чисел мира: ваниль берет его из часов.
fn seed_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

fn chunk_of(position: [f64; 3]) -> ChunkPos {
    (
        (position[0].floor() as i32) >> 4,
        (position[2].floor() as i32) >> 4,
    )
}

pub struct Game<'a> {
    shared: &'a Shared,
    players: BTreeMap<u64, Player>,
    slots: FxHashMap<ChunkPos, Slot>,
    /// Чанки, на которые у службы генерации есть билет.
    requested: HashSet<ChunkPos, FxBuild>,
    /// Чанки, у которых за тик изменилось число пользователей.
    dirty: Vec<ChunkPos>,
    /// Чанки, которым, возможно, пора пройти постобработку.
    unfinished: Vec<ChunkPos>,
    spawn: [f64; 3],
    game_time: i64,
    day_time: i64,
    next_entity: i32,
    /// Падающие блоки в полете.
    falling: Vec<falling::Thrown>,
    next_teleport: i32,
    focus_changed: bool,
    saved: Option<&'a Saved>,
    /// Идет автосохранение: еще остались измененные чанки.
    autosaving: bool,
    /// Случайные числа мира: возраст посаженных лоз, пятна мшистого ковра.
    random: LegacyRandom,
    /// `Level.randValue`: выбор клеток случайных тиков.
    cell_seed: i32,
}

impl<'a> Game<'a> {
    /// Берет точку появления из мира. В новом мире ставит ее на поверхность чанка начала координат.
    pub fn new(
        shared: &'a Shared,
        service: &ChunkService,
        saved: Option<&'a Saved>,
        level: LevelInfo,
    ) -> Self {
        let (x, y, z) = level.spawn.unwrap_or_else(|| {
            service.request(&[(0, 0)]);
            let origin = loop {
                let chunks = service.wait();
                if let Some(found) = chunks.into_iter().find(|c| c.pos == (0, 0)) {
                    break found;
                }
            };
            service.release(&[(0, 0)]);
            let heights = origin
                .chunk
                .surface_heights(Heightmap::MotionBlocking, &shared.world.blocks);
            (8, VERTICAL.min_y + i32::from(heights[8 * 16 + 8]), 8)
        });
        Self {
            shared,
            players: BTreeMap::new(),
            slots: HashMap::default(),
            unfinished: Vec::new(),
            requested: HashSet::default(),
            dirty: Vec::new(),
            spawn: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            game_time: level.game_time,
            day_time: level.day_time,
            next_entity: 1,
            falling: Vec::new(),
            next_teleport: 1,
            focus_changed: false,
            saved,
            autosaving: false,
            random: LegacyRandom::new(seed_now()),
            cell_seed: seed_now() as i32,
        }
    }

    fn spawn_block(&self) -> (i32, i32, i32) {
        let [x, y, z] = self.spawn.map(|v| v.floor() as i32);
        (x, y, z)
    }

    fn level(&self) -> LevelInfo {
        LevelInfo {
            seed: self.shared.world.seed,
            spawn: Some(self.spawn_block()),
            game_time: self.game_time,
            day_time: self.day_time,
        }
    }

    /// Выгружает ненужные чанки и по расписанию сохраняет измененные.
    fn keep_world(&mut self, service: &ChunkService) {
        let Some(saved) = self.saved else {
            return;
        };
        saved.store.set_time(self.game_time);
        if self.game_time % UNLOAD_EVERY == 0 {
            service.unload(UNLOAD_GRACE);
        }
        if self.game_time % AUTOSAVE_EVERY == 0 {
            self.autosaving = true;
            if let Err(e) = saved.dir.save_level(&self.level()) {
                eprintln!("сведения о мире не сохранены: {e}");
            }
        }
        if self.autosaving {
            self.autosaving = service.save_dirty(AUTOSAVE_PER_TICK) == AUTOSAVE_PER_TICK;
        }
    }

    /// Работает, пока не придет `Event::Shutdown`.
    pub fn run(&mut self, service: &ChunkService, events: &Receiver<Event>) {
        service.set_time(self.game_time);
        service.set_day_time(self.day_time);
        let mut next = Instant::now() + TICK;
        loop {
            loop {
                let now = Instant::now();
                if now >= next {
                    break;
                }
                match events.recv_timeout(next - now) {
                    Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(event) => self.handle(event, service),
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
            self.tick(service);
            next += TICK;
            // После долгой задержки пропущенные тики не догоняются.
            if Instant::now() > next + TICK * 10 {
                next = Instant::now();
            }
        }
    }

    fn handle(&mut self, event: Event, service: &ChunkService) {
        match event {
            Event::Join(joined) => self.join(joined),
            Event::Play(id, packet) => self.packet(id, packet, service),
            Event::Left(id) => self.leave(id),
            Event::Shutdown => {}
        }
    }

    fn tick(&mut self, service: &ChunkService) {
        self.game_time += 1;
        self.day_time += 1;
        service.set_time(self.game_time);
        service.set_day_time(self.day_time);
        self.run_block_ticks(service);
        self.run_fluid_ticks(service);
        self.run_random_ticks(service);
        self.run_falling(service);
        self.sync_requests(service);
        for chunk in service.poll() {
            self.chunk_ready(chunk);
        }
        self.post_process(service);
        self.keep_world(service);

        let now = Instant::now();
        let mut silent = Vec::new();
        let time = (self.game_time % 20 == 0).then(|| self.time_packet());
        for (&id, player) in &mut self.players {
            if now.duration_since(player.keep_alive_at) >= KEEP_ALIVE {
                if player.keep_alive_pending.is_some() {
                    silent.push(id);
                    continue;
                }
                let value = self.game_time;
                player.out.packet(play::keep_alive(value));
                player.keep_alive_pending = Some(value);
                player.keep_alive_at = now;
            }
            if let Some(packet) = &time {
                player.out.packet(packet.clone());
            }
            let batch = player.tracker.next_batch();
            if !batch.is_empty() {
                player.out.packet(play::chunk_batch_start());
                for pos in &batch {
                    let chunk = self.slots.get(pos).and_then(|s| s.chunk.clone());
                    player
                        .out
                        .chunk(chunk.expect("в очереди только готовые чанки"));
                }
                player
                    .out
                    .packet(play::chunk_batch_finished(batch.len() as i32));
            }
        }
        for id in silent {
            self.kick(id, "Истекло время ожидания ответа");
        }
        self.sync_players();
    }

    /// Сообщает службе генерации, какие чанки стали нужны и ненужны, и где стоят игроки.
    fn sync_requests(&mut self, service: &ChunkService) {
        if std::mem::take(&mut self.focus_changed) {
            let focus: Vec<ChunkPos> = self.players.values().map(|p| p.tracker.center()).collect();
            service.set_focus(&focus);
        }
        let mut request = Vec::new();
        let mut release = Vec::new();
        for pos in std::mem::take(&mut self.dirty) {
            if self.slots.get(&pos).is_some_and(|s| s.users > 0) {
                if self.requested.insert(pos) {
                    request.push(pos);
                }
            } else {
                self.slots.remove(&pos);
                if self.requested.remove(&pos) {
                    release.push(pos);
                }
            }
        }
        if !release.is_empty() {
            service.release(&release);
        }
        if !request.is_empty() {
            service.request(&request);
        }
    }

    fn chunk_ready(&mut self, full: FullChunk) {
        let pos = full.pos;
        let Some(slot) = self.slots.get_mut(&pos) else {
            return;
        };
        if slot.chunk.is_none() {
            slot.chunk = Some(Arc::new(CachedChunk::new(full)));
        }
        // этот чанк мог замкнуть окно соседа
        self.unfinished.extend(around(pos));
        if finished(&self.slots, pos) {
            for player in self.players.values_mut() {
                player.tracker.chunk_ready(pos);
            }
        }
    }

    /// Постобработка видимых чанков, чьи соседи уже построены (`ChunkMap.prepareTickingChunk`).
    fn post_process(&mut self, service: &ChunkService) {
        for pos in std::mem::take(&mut self.unfinished) {
            let marked = self
                .slots
                .get(&pos)
                .and_then(|s| s.chunk.as_ref())
                .is_some_and(|c| c.marked());
            if !marked || !self.players.values().any(|p| p.tracker.is_tracked(pos)) {
                continue;
            }
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            // Окна еще нет: чанк вернется в список вместе с недостающим соседом.
            let Some(((), edited)) = service.post_process(pos, |view, marks| {
                for &mark in marks {
                    placement::post_process(data, view, mark, random);
                }
            }) else {
                continue;
            };
            self.publish(edited);
            if finished(&self.slots, pos) {
                for player in self.players.values_mut() {
                    player.tracker.chunk_ready(pos);
                }
            }
        }
    }

    /// Приводит набор чанков игрока в соответствие с его местом и дальностью.
    fn update_view(&mut self, id: u64) {
        let limit = self.shared.config.view_distance;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let view = player.view_distance.clamp(2, limit.max(2));
        let center = chunk_of(player.position);
        if center != player.tracker.center() {
            player
                .out
                .packet(play::set_chunk_cache_center(center.0, center.1));
            self.focus_changed = true;
        }
        let change = player.tracker.set_view(center, view);
        for (x, z) in change.forget {
            player.out.packet(play::forget_level_chunk(x, z));
        }
        // сначала новые: общие соседи не должны выгрузиться и загрузиться снова
        for &pos in &change.added {
            hold(&mut self.slots, &mut self.dirty, pos);
        }
        for pos in change.removed {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        for pos in change.added {
            if finished(&self.slots, pos) {
                player.tracker.chunk_ready(pos);
            } else {
                self.unfinished.push(pos);
            }
        }
    }

    fn time_packet(&self) -> Vec<u8> {
        let clock = self
            .shared
            .registries
            .id("world_clock", DIMENSION)
            .unwrap_or(0);
        play::set_time(self.game_time, &[(clock, self.day_time, 1.0)])
    }

    fn broadcast(&self, packet: &[u8]) {
        for player in self.players.values() {
            player.out.packet(packet.to_vec());
        }
    }

    fn announce(&self, text: &str) {
        println!("{text}");
        self.broadcast(&play::system_chat(text, false));
    }

    fn info(player: &Player) -> play::PlayerInfo<'_> {
        play::PlayerInfo {
            uuid: player.uuid,
            name: &player.name,
            game_mode: i32::from(CREATIVE),
            latency: 0,
        }
    }

    fn join(&mut self, joined: Joined) {
        // Повторный вход под тем же именем вытесняет прежнее соединение.
        let same = self
            .players
            .iter()
            .find(|(_, p)| p.uuid == joined.uuid)
            .map(|(&id, _)| id);
        if let Some(old) = same {
            self.kick(old, "Вход с другого места");
        }

        let entity_id = self.next_entity;
        self.next_entity += 1;
        let teleport = self.next_teleport;
        self.next_teleport += 1;
        let player = Player {
            name: joined.name,
            uuid: joined.uuid,
            entity_id,
            out: joined.out,
            position: self.spawn,
            rotation: (0.0, 0.0),
            tracker: Tracker::default(),
            view_distance: joined.settings.view_distance,
            teleport: Some(teleport),
            keep_alive_at: Instant::now(),
            keep_alive_pending: None,
            inventory: [None; 46],
            held: 0,
            sneaking: false,
            sprinting: false,
            flying: false,
            on_ground: false,
            skin_parts: joined.settings.skin_parts,
            main_hand: joined.settings.main_hand,
            watchers: BTreeSet::new(),
            sent: entities::Sent::new(
                self.spawn,
                joined.settings.skin_parts,
                joined.settings.main_hand,
            ),
        };
        let spawn_block = self.spawn_block();
        let config = &self.shared.config;
        let view = player.view_distance.clamp(2, config.view_distance.max(2));
        let dimension_type = self
            .shared
            .registries
            .id("dimension_type", DIMENSION)
            .unwrap_or(0);

        let out = &player.out;
        out.packet(play::login(&play::Login {
            entity_id: player.entity_id,
            hardcore: false,
            dimensions: &[DIMENSION],
            max_players: config.max_players as i32,
            view_distance: view,
            simulation_distance: config.simulation_distance,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type,
                dimension: DIMENSION,
                hashed_seed: obfuscate_seed(self.shared.world.seed),
                game_mode: CREATIVE,
                previous_game_mode: -1,
                debug: false,
                flat: false,
                portal_cooldown: 0,
                sea_level: self.shared.world.sea_level,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }));
        out.packet(play::change_difficulty(2, false));
        out.packet(play::player_abilities(CREATIVE_ABILITIES, 0.05, 0.1));
        out.packet(play::set_held_slot(0));
        // 24: уровень прав 0.
        out.packet(play::entity_event(player.entity_id, 24));
        out.packet(play::player_position(
            teleport,
            player.position,
            [0.0; 3],
            0.0,
            0.0,
            0,
        ));

        let mut everyone: Vec<play::PlayerInfo> = self.players.values().map(Self::info).collect();
        everyone.push(Self::info(&player));
        out.packet(play::player_info_add(&everyone));
        self.broadcast(&play::player_info_add(&[Self::info(&player)]));

        out.packet(play::initialize_border(59_999_968.0, 29_999_984, 5, 300));
        out.packet(self.time_packet());
        out.packet(play::set_default_spawn_position(
            DIMENSION,
            spawn_block,
            0.0,
            0.0,
        ));
        out.packet(play::game_event(play::LEVEL_CHUNKS_LOAD_START, 0.0));
        let center = chunk_of(player.position);
        out.packet(play::set_chunk_cache_center(center.0, center.1));

        let name = player.name.clone();
        self.players.insert(joined.id, player);
        self.shared
            .online
            .store(self.players.len(), Ordering::Relaxed);
        self.focus_changed = true;
        self.update_view(joined.id);
        self.announce(&format!("{name} заходит на сервер"));
    }

    fn leave(&mut self, id: u64) {
        let Some(player) = self.players.remove(&id) else {
            return;
        };
        for pos in player.tracker.tracked() {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        self.shared
            .online
            .store(self.players.len(), Ordering::Relaxed);
        self.focus_changed = true;
        self.forget_player(id, &player);
        self.broadcast(&play::player_info_remove(&[player.uuid]));
        self.announce(&format!("{} выходит", player.name));
    }

    fn kick(&mut self, id: u64, reason: &str) {
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::disconnect(reason));
            player.out.close();
            self.leave(id);
        }
    }

    fn packet(&mut self, id: u64, packet: Play, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        match packet {
            Play::AcceptTeleportation(n) => {
                if player.teleport == Some(n) {
                    player.teleport = None;
                }
            }
            Play::ChunkBatchReceived(rate) => player.tracker.batch_received(rate),
            Play::ClientInformation(info) => {
                player.view_distance = i32::from(info.view_distance);
                player.skin_parts = info.skin_parts;
                player.main_hand = info.main_hand;
                self.update_view(id);
            }
            Play::KeepAlive(value) => {
                if player.keep_alive_pending == Some(value) {
                    player.keep_alive_pending = None;
                } else {
                    self.kick(id, "Неверный ответ на проверку связи");
                }
            }
            Play::Move {
                position,
                rotation,
                flags,
            } => {
                if player.teleport.is_some() {
                    return;
                }
                player.on_ground = flags & 1 != 0;
                if let Some(rotation) = rotation
                    && rotation.0.is_finite()
                    && rotation.1.is_finite()
                {
                    player.rotation = rotation;
                }
                if let Some(position) = position {
                    let sane = position
                        .iter()
                        .all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE);
                    if !sane {
                        self.kick(id, "Недопустимые координаты");
                        return;
                    }
                    let moved = chunk_of(position) != chunk_of(player.position);
                    player.position = position;
                    if moved {
                        self.update_view(id);
                    }
                }
            }
            Play::Chat(text) => {
                let line = format!("<{}> {text}", player.name);
                self.announce(&line);
            }
            Play::Command(command) => {
                let text = format!("Неизвестная команда: {command}");
                player.out.packet(play::system_chat(&text, false));
            }
            Play::Action(action) => self.dig(id, action, service),
            Play::UseItemOn(click) => self.use_item_on(id, click, service),
            Play::UseItem(used) => self.use_item(id, used, service),
            Play::SetCarriedItem(slot) => {
                if let Ok(slot @ 0..9) = usize::try_from(slot) {
                    player.held = slot;
                }
            }
            Play::SetCreativeSlot { slot, item } => {
                // Ячейка 0 это результат крафта, отрицательные выбрасывают предмет.
                if let Ok(slot @ 1..=actions::OFFHAND) = usize::try_from(slot) {
                    player.inventory[slot] = item;
                }
            }
            Play::PlayerInput(keys) => player.sneaking = keys & 32 != 0,
            Play::PlayerCommand(1) => player.sprinting = true,
            Play::PlayerCommand(2) => player.sprinting = false,
            // Разрешение летать в творческом режиме есть всегда.
            Play::Abilities { flying } => player.flying = flying,
            Play::Swing(hand) => {
                let entity = player.entity_id;
                let action = if hand == 0 { 0 } else { 3 };
                self.send_to_watchers(id, &play::animate(entity, action));
            }
            Play::PlayerCommand(_) | Play::PlayerLoaded | Play::TickEnd | Play::Other(_) => {}
        }
    }
}

/// Отдельная функция, чтобы служба генерации жила ровно столько, сколько тик-цикл. Возвращает
/// сведения о мире на момент остановки; измененные чанки уже отданы хранилищу.
pub fn run(
    shared: &Shared,
    events: &Receiver<Event>,
    saved: Option<&Saved>,
    level: LevelInfo,
) -> LevelInfo {
    let pipeline = shared.world.pipeline();
    let store = saved.map(|s| &s.store as &dyn ChunkStore);
    pipeline.serve_stored(shared.config.threads, store, |service| {
        let mut game = Game::new(shared, service, saved, level);
        game.run(service, events);
        game.settle_falling(service);
        service.close();
        game.level()
    })
}
