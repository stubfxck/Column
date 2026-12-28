//! Хранилище испытаний (`VaultBlockEntity`): открывается ключом и выдает каждому игроку награду
//! один раз. Что в нем лежит, записано в данных блока; часть из них (`shared_data`) видит клиент.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::blocks::StateId;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::Game;
use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::fight::{uuid_of, uuid_tag};
use super::stats::Kind;
use super::survival::{CREATIVE, SPECTATOR};
use crate::items::{Items, Stack};
use crate::placement::{self, Pos};

const REWARD: &str = "minecraft:chests/trial_chambers/reward";
const UNLOCKING_TICKS: i64 = 14;
const PAUSE: i64 = 20;
const FAIL_SOUND_PAUSE: i64 = 15;
const MAX_REWARDED: usize = 128;
/// События мира: загорелось, погасло, выдало предмет.
const ACTIVATED: i32 = 3015;
const DEACTIVATED: i32 = 3016;
const EJECTED: i32 = 3017;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Inactive,
    Active,
    Unlocking,
    Ejecting,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Active => "active",
            Self::Unlocking => "unlocking",
            Self::Ejecting => "ejecting",
        }
    }

    fn of(name: &str) -> Self {
        match name {
            "active" => Self::Active,
            "unlocking" => Self::Unlocking,
            "ejecting" => Self::Ejecting,
            _ => Self::Inactive,
        }
    }
}

pub(super) struct Vault {
    /// Данные блока, из которых все взято: чужая правка заставляет перечитать их.
    nbt: Option<Arc<Tag>>,
    loot: String,
    display_loot: Option<String>,
    activation: f64,
    deactivation: f64,
    key: Option<Stack>,
    rewarded: Vec<u128>,
    resumes: i64,
    eject: Vec<Stack>,
    total: usize,
    last_fail: i64,
    display: Option<Stack>,
    connected: BTreeSet<u128>,
    unsaved: bool,
    /// Изменилось то, что видит клиент.
    changed: bool,
}

impl Vault {
    fn load(table: &Items, nbt: Option<Arc<Tag>>) -> Self {
        let field = |path: [&str; 2]| nbt.as_ref().and_then(|n| n.get(path[0])?.get(path[1]));
        let item = |tag: &Tag| table.read(tag).map(|(_, stack)| stack);
        let number = |name: &str, fallback: f64| match field(["config", name]) {
            Some(Tag::Double(v)) => *v,
            _ => fallback,
        };
        let text = |name: &str| field(["config", name]).and_then(Tag::as_str);
        let list = |path: [&str; 2]| field(path).and_then(Tag::as_list).into_iter().flatten();
        let key = match field(["config", "key_item"]) {
            Some(tag) => item(tag),
            None => table.id("minecraft:trial_key").map(|id| Stack::new(id, 1)),
        };
        let resumes = match field(["server_data", "state_updating_resumes_at"]) {
            Some(Tag::Long(v)) => *v,
            _ => 0,
        };
        let total = field(["server_data", "total_ejections_needed"]).and_then(Tag::as_int);
        Self {
            loot: text("loot_table").unwrap_or(REWARD).to_string(),
            display_loot: text("override_loot_table_to_display").map(str::to_string),
            activation: number("activation_range", 4.0),
            deactivation: number("deactivation_range", 4.5),
            key,
            rewarded: list(["server_data", "rewarded_players"])
                .filter_map(uuid_of)
                .collect(),
            resumes,
            eject: list(["server_data", "items_to_eject"])
                .filter_map(item)
                .collect(),
            total: total.unwrap_or(0).max(0) as usize,
            last_fail: 0,
            display: field(["shared_data", "display_item"]).and_then(item),
            connected: list(["shared_data", "connected_players"])
                .filter_map(uuid_of)
                .collect(),
            unsaved: false,
            changed: false,
            nbt,
        }
    }

    fn shared(&self, table: &Items) -> Tag {
        let mut fields = Vec::new();
        if let Some(display) = &self.display {
            fields.push(("display_item".to_string(), table.write_item(display)));
        }
        let players = self.connected.iter().map(|&id| uuid_tag(id)).collect();
        fields.push(("connected_players".to_string(), Tag::List(players)));
        let range = Tag::Double(self.deactivation);
        fields.push(("connected_particles_range".to_string(), range));
        Tag::Compound(fields)
    }

    fn store(&self, table: &Items) -> Tag {
        let mut fields = match self.nbt.as_deref() {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        let players = self.rewarded.iter().map(|&id| uuid_tag(id)).collect();
        let eject = self.eject.iter().map(|s| table.write_item(s)).collect();
        let server = Tag::Compound(vec![
            ("rewarded_players".to_string(), Tag::List(players)),
            (
                "state_updating_resumes_at".to_string(),
                Tag::Long(self.resumes),
            ),
            ("items_to_eject".to_string(), Tag::List(eject)),
            (
                "total_ejections_needed".to_string(),
                Tag::Int(self.total as i32),
            ),
        ]);
        for (name, value) in [("server_data", server), ("shared_data", self.shared(table))] {
            match fields.iter_mut().find(|f| f.0 == name) {
                Some(field) => field.1 = value,
                None => fields.push((name.to_string(), value)),
            }
        }
        Tag::Compound(fields)
    }

    fn show(&mut self, display: Option<Stack>) {
        let same = match (&self.display, &display) {
            (Some(a), Some(b)) => a.item == b.item && a.count == b.count,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.display = display;
            self.changed = true;
        }
    }
}

/// Что из данных хранилища видит клиент.
pub(crate) fn shown(nbt: Option<&Tag>) -> Tag {
    let shared = nbt.and_then(|n| n.get("shared_data"));
    let fields = shared.map(|s| ("shared_data".to_string(), s.clone()));
    Tag::Compound(fields.into_iter().collect())
}

pub(super) type Vaults = BTreeMap<Pos, Vault>;

impl Game<'_> {
    fn vault_state(&self, pos: Pos) -> Option<(StateId, State, bool)> {
        let state = self.block(pos);
        let reg = &self.shared.world.blocks.reg;
        if reg.name(state) != "minecraft:vault" {
            return None;
        }
        let phase = State::of(reg.property(state, "vault_state").unwrap_or(""));
        Some((state, phase, reg.property(state, "ominous") == Some("true")))
    }

    /// Берет хранилище под присмотр: поставили блок или загрузился чанк.
    pub(super) fn watch_vault(&mut self, pos: Pos) {
        if !self.vaults.contains_key(&pos) {
            let nbt = self.block_entity_at(pos).flatten();
            let vault = Vault::load(&self.shared.item_table, nbt);
            self.vaults.insert(pos, vault);
        }
    }

    pub(super) fn wake_vaults(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if self.vault_state(pos).is_some() {
                let vault = Vault::load(&self.shared.item_table, Some(nbt.clone()));
                self.vaults.insert(pos, vault);
            }
        }
    }

    /// Дописывает ушедшие вперед сроки: всех хранилищ или только из этих чанков.
    pub(super) fn flush_vaults(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let stale: Vec<Pos> = self
            .vaults
            .iter()
            .filter(|(pos, vault)| {
                vault.unsaved && chunks.is_none_or(|c| c.contains(&chunk_of_block(**pos)))
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            if self.vault_state(pos).is_some() {
                self.save_vault(pos, service);
            }
        }
        if let Some(chunks) = chunks {
            self.vaults
                .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
        }
    }

    fn save_vault(&mut self, pos: Pos, service: &ChunkService) {
        let table = &self.shared.item_table;
        let Some(vault) = self.vaults.get_mut(&pos) else {
            return;
        };
        let nbt = Arc::new(vault.store(table));
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, nbt.clone());
        });
        if let Some(((), edited)) = result {
            vault.nbt = Some(nbt);
            vault.unsaved = false;
            self.publish(edited);
        }
    }

    /// Видимое клиенту изменилось: данные пишутся в чанк и уходят смотрящим.
    fn settle_vault(&mut self, pos: Pos, service: &ChunkService) {
        if !self.vaults.get(&pos).is_some_and(|v| v.changed) {
            return;
        }
        self.save_vault(pos, service);
        let state = self.block(pos);
        let shared = self.shared;
        let kind = shared
            .encoder
            .block_entity_kind(&shared.world.blocks, state);
        let (Some(kind), Some(vault)) = (kind, self.vaults.get_mut(&pos)) else {
            return;
        };
        vault.changed = false;
        let data = shown(vault.nbt.as_deref());
        let packet = play::block_entity_data(pos, kind, &data);
        self.send_to_viewers(chunk_of_block(pos), &packet, None);
    }

    pub(super) fn tick_vaults(&mut self, service: &ChunkService) {
        if self.vaults.is_empty() {
            return;
        }
        let positions: Vec<Pos> = self.vaults.keys().copied().collect();
        for pos in positions {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            let Some((_, state, ominous)) = self.vault_state(pos) else {
                self.vaults.remove(&pos);
                continue;
            };
            // блок или его данные переписали мимо нас
            let nbt = self.block_entity_at(pos).flatten();
            let stale = self.vaults.get(&pos).is_some_and(|v| {
                nbt.as_ref()
                    .is_some_and(|n| v.nbt.as_ref().is_none_or(|old| !Arc::ptr_eq(old, n)))
            });
            if stale {
                let vault = Vault::load(&self.shared.item_table, nbt);
                self.vaults.insert(pos, vault);
            }
            if state == State::Active && self.game_time % PAUSE == 0 {
                self.cycle_display(pos, state);
            }
            let resumes = self.vaults.get(&pos).map_or(i64::MAX, |v| v.resumes);
            if self.game_time >= resumes {
                let next = self.step_vault(pos, state);
                if next != state {
                    self.turn_vault(pos, (state, next), ominous, service);
                }
            }
            self.settle_vault(pos, service);
        }
    }

    /// Ключ есть, и хранилище не спит: награду выдать можно.
    fn may_eject(vault: &Vault, state: State) -> bool {
        vault.key.is_some() && state != State::Inactive
    }

    fn cycle_display(&mut self, pos: Pos, state: State) {
        let Some(vault) = self.vaults.get(&pos) else {
            return;
        };
        let table = vault.display_loot.as_ref().unwrap_or(&vault.loot).clone();
        let display = Self::may_eject(vault, state)
            .then(|| {
                let shared = self.shared;
                let seed = i64::from(self.random.next_int());
                let mut slots = vec![None; 27];
                shared.loot.fill(
                    &shared.item_table,
                    &table,
                    seed,
                    None,
                    None,
                    &mut slots,
                );
                let found: Vec<Stack> = slots.into_iter().flatten().collect();
                let count = found.len() as i32;
                (count > 0).then(|| {
                    let at = self.random.next_int_bounded(count) as usize;
                    found[at].clone()
                })
            })
            .flatten();
        if let Some(vault) = self.vaults.get_mut(&pos) {
            vault.show(display);
        }
    }

    /// Кто из игроков рядом еще не получил награду.
    fn connect_vault(&mut self, pos: Pos, range: f64) {
        let Some(vault) = self.vaults.get_mut(&pos) else {
            return;
        };
        let near: BTreeSet<u128> = self
            .players
            .values()
            .filter(|p| {
                let at = p.position.map(|v| v.floor());
                let away: f64 = (0..3)
                    .map(|i| (at[i] - f64::from([pos.0, pos.1, pos.2][i])).powi(2))
                    .sum();
                p.game_mode != SPECTATOR && p.vitals.alive() && away < range * range
            })
            .map(|p| p.uuid)
            .filter(|uuid| !vault.rewarded.contains(uuid))
            .collect();
        if vault.connected != near {
            vault.connected = near;
            vault.changed = true;
        }
    }

    /// Следующее состояние, когда вышел срок (`VaultState.tickAndGetNext`).
    fn step_vault(&mut self, pos: Pos, state: State) -> State {
        let now = self.game_time;
        let Some(vault) = self.vaults.get_mut(&pos) else {
            return state;
        };
        vault.unsaved = true;
        vault.resumes = now + PAUSE;
        match state {
            State::Unlocking => State::Ejecting,
            State::Ejecting => {
                let left = vault.eject.len();
                let Some(stack) = vault.eject.pop() else {
                    vault.total = 0;
                    let range = vault.deactivation;
                    return self.settled(pos, range);
                };
                let total = vault.total;
                let next = vault.eject.last().cloned();
                vault.show(next);
                let progress = if total == 1 {
                    1.0
                } else {
                    1.0 - (left as f32 - 1.0) / (total as f32 - 1.0)
                };
                self.throw_reward(pos, stack, progress);
                State::Ejecting
            }
            State::Inactive => {
                let range = vault.activation;
                self.settled(pos, range)
            }
            State::Active => {
                let range = vault.deactivation;
                self.settled(pos, range)
            }
        }
    }

    fn settled(&mut self, pos: Pos, range: f64) -> State {
        self.connect_vault(pos, range);
        if self
            .vaults
            .get(&pos)
            .is_some_and(|v| !v.connected.is_empty())
        {
            State::Active
        } else {
            State::Inactive
        }
    }

    /// Предмет вылетает вверх (`DefaultDispenseItemBehavior.spawnItem`).
    fn throw_reward(&mut self, pos: Pos, stack: Stack, progress: f32) {
        let position = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 1.2 - 0.125,
            f64::from(pos.2) + 0.5,
        ];
        let random = &mut self.random;
        let spread = 0.017_227_5 * 2.0;
        let mut triangle =
            |mode: f64| mode + spread * (random.next_double() - random.next_double());
        let velocity = [triangle(0.0), triangle(0.2), triangle(0.0)];
        self.drop_item(position, velocity, stack, 0);
        let event = play::level_event(EJECTED, pos, 0);
        self.send_to_viewers(chunk_of_block(pos), &event, None);
        let pitch = 0.8 + 0.4 * progress;
        self.block_sound_pitched(pos, "minecraft:block.vault.eject_item", pitch);
    }

    /// Смена состояния блока со звуками и событиями (`onExit`, `onEnter`).
    fn turn_vault(
        &mut self,
        pos: Pos,
        (from, to): (State, State),
        ominous: bool,
        service: &ChunkService,
    ) {
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        let Some(next) = data.reg.with_property(state, "vault_state", to.name()) else {
            return;
        };
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::replace(data, view, pos, next, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
        if from == State::Ejecting {
            self.block_sound(pos, "minecraft:block.vault.close_shutter");
        }
        match to {
            State::Inactive => {
                if let Some(vault) = self.vaults.get_mut(&pos) {
                    vault.show(None);
                }
                let event = play::level_event(DEACTIVATED, pos, i32::from(ominous));
                self.send_to_viewers(chunk_of_block(pos), &event, None);
            }
            State::Active => {
                if self.vaults.get(&pos).is_some_and(|v| v.display.is_none()) {
                    self.cycle_display(pos, to);
                }
                let event = play::level_event(ACTIVATED, pos, i32::from(ominous));
                self.send_to_viewers(chunk_of_block(pos), &event, None);
            }
            State::Unlocking => self.block_sound(pos, "minecraft:block.vault.insert_item"),
            State::Ejecting => self.block_sound(pos, "minecraft:block.vault.open_shutter"),
        }
    }

    /// Щелчок предметом по горящему хранилищу; `true`, если щелчок на этом кончен.
    pub(super) fn use_vault(
        &mut self,
        id: u64,
        pos: Pos,
        slot: usize,
        service: &ChunkService,
    ) -> bool {
        let Some((_, state, ominous)) = self.vault_state(pos) else {
            return false;
        };
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let hands = [HOTBAR + player.held, OFFHAND];
        if player.sneaking && hands.iter().any(|&i| player.inventory[i].is_some()) {
            return false;
        }
        let Some(stack) = player.inventory[slot].clone() else {
            return false;
        };
        if player.game_mode == SPECTATOR || state != State::Active {
            return false;
        }
        let (uuid, mode) = (player.uuid, player.game_mode);
        let luck = self.attribute(player, "minecraft:luck") as f32;
        self.watch_vault(pos);
        let now = self.game_time;
        let Some(vault) = self.vaults.get_mut(&pos) else {
            return true;
        };
        let Some(key) = vault.key.clone() else {
            return true;
        };
        let fits = stack.item == key.item
            && stack.components == key.components
            && stack.saved == key.saved
            && stack.count >= key.count;
        let refusal = if !fits {
            Some("minecraft:block.vault.insert_item_fail")
        } else if vault.rewarded.contains(&uuid) {
            Some("minecraft:block.vault.reject_rewarded_player")
        } else {
            None
        };
        if let Some(sound) = refusal {
            if now >= vault.last_fail + FAIL_SOUND_PAUSE {
                vault.last_fail = now;
                self.block_sound(pos, sound);
            }
            return true;
        }
        let shared = self.shared;
        let table = vault.loot.clone();
        let seed = shared.world.seed;
        let found = shared
            .loot
            .reward(&shared.item_table, &table, luck, seed);
        if found.is_empty() {
            return true;
        }
        vault.total = found.len();
        vault.show(found.last().cloned());
        vault.eject = found;
        vault.resumes = now + UNLOCKING_TICKS;
        vault.unsaved = true;
        vault.rewarded.push(uuid);
        if vault.rewarded.len() > MAX_REWARDED {
            vault.rewarded.remove(0);
        }
        let range = vault.deactivation;
        self.count_stat(id, Kind::Used, stack.item, 1);
        if mode != CREATIVE {
            for _ in 0..key.count {
                self.consume(id, slot);
            }
        }
        self.turn_vault(pos, (state, State::Unlocking), ominous, service);
        self.connect_vault(pos, range);
        self.settle_vault(pos, service);
        true
    }
}
