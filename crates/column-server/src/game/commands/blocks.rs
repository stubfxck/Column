//! Командные блоки (`CommandBlock`, `CommandBlockEntity`, `BaseCommandBlock`): питание, тики,
//! цепочки и окно правки.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use column_protocol::clientbound::play;
use column_protocol::serverbound::CommandBlockEdit;
use column_protocol::text::Text;
use column_worldgen::features::level::BlockView;
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkService;

use super::execute::Sink;
use super::{Dimensions, Game, Source};
use crate::game::actions::chunk_of_block;
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Куда уходит ответ команды блока: в его последний вывод.
pub(super) type Record = Arc<Mutex<Option<Text>>>;

/// Когда блок выполняется.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// Цепной: вслед за тем, что стоит перед ним.
    Chain,
    /// Повторяющий: каждый тик, пока запитан.
    Repeat,
    /// Импульсный: по переднему фронту сигнала.
    Impulse,
}

impl Mode {
    fn of(block: &str) -> Option<Self> {
        match block {
            "minecraft:command_block" => Some(Self::Impulse),
            "minecraft:repeating_command_block" => Some(Self::Repeat),
            "minecraft:chain_command_block" => Some(Self::Chain),
            _ => None,
        }
    }

    fn block(self) -> &'static str {
        match self {
            Self::Impulse => "minecraft:command_block",
            Self::Repeat => "minecraft:repeating_command_block",
            Self::Chain => "minecraft:chain_command_block",
        }
    }
}

/// Данные командного блока.
#[derive(Clone, Debug)]
struct Data {
    command: String,
    success: i32,
    track: bool,
    last_output: Option<Tag>,
    update_last: bool,
    last_execution: i64,
    powered: bool,
    condition_met: bool,
    auto: bool,
    custom_name: Option<Tag>,
}

impl Data {
    /// `chain`: цепной блок без своих данных считается всегда активным.
    fn load(nbt: Option<&Tag>, chain: bool) -> Self {
        let field = |name: &str| nbt.and_then(|n| n.get(name));
        let flag = |name: &str, or: bool| field(name).and_then(Tag::as_int).map_or(or, |v| v != 0);
        Self {
            command: field("Command")
                .and_then(Tag::as_str)
                .unwrap_or("")
                .to_string(),
            success: field("SuccessCount").and_then(Tag::as_int).unwrap_or(0),
            track: flag("TrackOutput", true),
            last_output: field("LastOutput").cloned(),
            update_last: flag("UpdateLastExecution", true),
            last_execution: field("LastExecution").and_then(Tag::as_long).unwrap_or(-1),
            powered: flag("powered", false),
            condition_met: flag("conditionMet", false),
            auto: flag("auto", chain),
            custom_name: field("CustomName").cloned(),
        }
    }

    fn save(&self) -> Tag {
        let flag = |on: bool| Tag::Byte(i8::from(on));
        let mut fields = vec![
            ("Command".to_string(), Tag::String(self.command.clone())),
            ("SuccessCount".to_string(), Tag::Int(self.success)),
            ("TrackOutput".to_string(), flag(self.track)),
            ("UpdateLastExecution".to_string(), flag(self.update_last)),
            ("powered".to_string(), flag(self.powered)),
            ("conditionMet".to_string(), flag(self.condition_met)),
            ("auto".to_string(), flag(self.auto)),
        ];
        if let Some(name) = &self.custom_name {
            fields.push(("CustomName".to_string(), name.clone()));
        }
        if self.track
            && let Some(output) = &self.last_output
        {
            fields.push(("LastOutput".to_string(), output.clone()));
        }
        if self.update_last && self.last_execution != -1 {
            fields.push(("LastExecution".to_string(), Tag::Long(self.last_execution)));
        }
        Tag::Compound(fields)
    }
}

/// Часы и минуты для строки вывода, по Гринвичу.
fn clock() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let day = now % 86_400;
    format!("[{:02}:{:02}:{:02}] ", day / 3600, day / 60 % 60, day % 60)
}

fn towards(facing: &str) -> Pos {
    match facing {
        "down" => (0, -1, 0),
        "up" => (0, 1, 0),
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        _ => (1, 0, 0),
    }
}

/// `Direction.toYRot`: у вертикальных получается восток.
fn yaw_of(facing: &str) -> f32 {
    match facing {
        "south" => 0.0,
        "west" => 90.0,
        "north" => 180.0,
        _ => 270.0,
    }
}

impl Game<'_> {
    pub(crate) fn command_mode(&self, pos: Pos) -> Option<Mode> {
        Mode::of(self.shared.world.blocks.reg.name(self.block(pos)))
    }

    fn command_property(&self, pos: Pos, name: &str) -> &str {
        let reg = &self.shared.world.blocks.reg;
        reg.property(self.block(pos), name).unwrap_or("")
    }

    fn command_data(&self, pos: Pos) -> Option<Data> {
        let mode = self.command_mode(pos)?;
        let nbt = self.block_entity_at(pos)?;
        Some(Data::load(nbt.as_deref(), mode == Mode::Chain))
    }

    fn store_command(&mut self, pos: Pos, data: &Data, service: &ChunkService) {
        let nbt = Arc::new(data.save());
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, nbt);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// `markConditionMet`: условному нужен удачный командный блок за спиной.
    fn condition_holds(&self, pos: Pos) -> bool {
        if self.command_property(pos, "conditional") != "true" {
            return true;
        }
        let back = towards(self.command_property(pos, "facing"));
        let behind = (pos.0 - back.0, pos.1 - back.1, pos.2 - back.2);
        self.command_data(behind).is_some_and(|d| d.success > 0)
    }

    fn schedule_command(&mut self, pos: Pos, service: &ChunkService) {
        let shared = self.shared;
        let result = service.edit(chunk_of_block(pos), |view| {
            let state = view.get(pos.0, pos.1, pos.2);
            let block = shared.world.blocks.reg.block_index_of(state);
            view.schedule_block_tick(pos.0, pos.1, pos.2, block, 1);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Сила компаратора сменилась.
    fn command_signal(&mut self, pos: Pos, service: &ChunkService) {
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::signal_changed(&shared.world.blocks, view, pos, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Весть от соседа (`neighborChanged`): передний фронт сигнала запускает блок.
    pub(crate) fn power_command(&mut self, pos: Pos, service: &ChunkService) {
        let Some(mode) = self.command_mode(pos) else {
            return;
        };
        let Some(mut data) = self.command_data(pos) else {
            return;
        };
        let shared = self.shared;
        let powered = service
            .edit(chunk_of_block(pos), |view| {
                placement::powered_by(&shared.world.blocks, view, pos)
            })
            .is_some_and(|(powered, _)| powered);
        if powered == data.powered {
            return;
        }
        data.powered = powered;
        let starts = powered && !data.auto && mode != Mode::Chain;
        if starts {
            data.condition_met = self.condition_holds(pos);
        }
        self.store_command(pos, &data, service);
        if starts {
            self.schedule_command(pos, service);
        }
    }

    /// Окно командного блока: клиент открывает его, получив данные блока.
    pub(crate) fn open_command_block(&mut self, id: u64, pos: Pos) {
        let Some(data) = self.command_data(pos) else {
            return;
        };
        let state = self.block(pos);
        let blocks = &self.shared.world.blocks;
        let Some(kind) = self.shared.encoder.block_entity_kind(blocks, state) else {
            return;
        };
        if let Some(player) = self.players.get(&id) {
            let packet = play::block_entity_data(pos, kind, &data.save());
            player.out.packet(packet);
        }
    }

    /// `handleSetCommandBlock`: что набрали в окне.
    pub(crate) fn edit_command_block(
        &mut self,
        id: u64,
        edit: CommandBlockEdit,
        service: &ChunkService,
    ) {
        if !self.may_use_master_blocks(id) {
            return self.tell_player(id, Text::translate("advMode.notAllowed", Vec::new()));
        }
        let pos = edit.position;
        let Some(old) = self.command_mode(pos) else {
            return;
        };
        let Some(mut data) = self.command_data(pos) else {
            return;
        };
        let mode = match edit.mode {
            0 => Mode::Chain,
            1 => Mode::Repeat,
            _ => Mode::Impulse,
        };
        let shared = self.shared;
        let reg = &shared.world.blocks.reg;
        let facing = self.command_property(pos, "facing").to_string();
        let conditional = if edit.conditional { "true" } else { "false" };
        let Some(state) = reg.default_state(mode.block()) else {
            return;
        };
        let state = reg.with_property(state, "facing", &facing).unwrap_or(state);
        let state = reg
            .with_property(state, "conditional", conditional)
            .unwrap_or(state);
        if state != self.block(pos) {
            let random = &mut self.random;
            let result = service.edit(chunk_of_block(pos), |view| {
                placement::replace(&shared.world.blocks, view, pos, state, random);
            });
            if let Some(((), edited)) = result {
                self.publish(edited);
            }
        }
        data.command = edit.command;
        data.success = 0;
        data.track = edit.track_output;
        if !data.track {
            data.last_output = None;
        }
        let mut starts = !data.auto && edit.automatic && !data.powered && mode != Mode::Chain;
        data.auto = edit.automatic;
        // смена на повторяющий сразу запускает активный блок
        starts |= old != mode && mode == Mode::Repeat && (data.powered || data.auto);
        if starts {
            data.condition_met = self.condition_holds(pos);
        }
        self.store_command(pos, &data, service);
        if starts {
            self.schedule_command(pos, service);
        }
        if !data.command.is_empty() {
            let key = if shared.rules.on(Rule::CommandBlocksWork) {
                "advMode.setCommand.success"
            } else {
                "advMode.setCommand.disabled"
            };
            let args = vec![Text::literal(data.command)];
            self.tell_player(id, Text::translate(key, args));
        }
    }

    fn tell_player(&self, id: u64, text: Text) {
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::system_chat(&text, false));
        }
    }
}

impl Dimensions<'_, '_> {
    /// Разбирает накопленное за тик: вести соседей и тики командных блоков, по порядку.
    pub(crate) fn run_command_blocks(&mut self) {
        for at in 0..self.games.len() {
            let service = self.services[at];
            for (pos, ticked) in std::mem::take(&mut self.games[at].commanded) {
                if ticked {
                    self.tick_command_block(at, pos);
                } else {
                    self.games[at].power_command(pos, service);
                }
            }
        }
    }

    /// `CommandBlock.tick`.
    fn tick_command_block(&mut self, at: usize, pos: Pos) {
        let service = self.services[at];
        let game = &mut self.games[at];
        let Some(mode) = game.command_mode(pos) else {
            return;
        };
        let Some(mut data) = game.command_data(pos) else {
            return;
        };
        let conditional = game.command_property(pos, "conditional") == "true";
        let met = data.condition_met;
        match mode {
            Mode::Chain => return,
            // повторяющий проверяет условие для следующего тика
            Mode::Repeat => data.condition_met = game.condition_holds(pos),
            Mode::Impulse => {}
        }
        if !met && conditional {
            data.success = 0;
        }
        let again = mode == Mode::Repeat && (data.powered || data.auto);
        game.store_command(pos, &data, service);
        if again {
            game.schedule_command(pos, service);
        }
        if met {
            if !data.command.is_empty() {
                self.run_block(at, pos);
            } else if let Some(mut data) = self.games[at].command_data(pos) {
                data.success = 0;
                self.games[at].store_command(pos, &data, service);
            }
            self.games[at].command_signal(pos, service);
            self.run_chain(at, pos);
        }
    }

    /// `executeChain`: цепные блоки по направлению друг за другом.
    fn run_chain(&mut self, at: usize, from: Pos) {
        let service = self.services[at];
        let limit = self.shared.rules.get(Rule::MaxCommandSequenceLength);
        let mut pos = from;
        let mut facing = towards(self.games[at].command_property(from, "facing"));
        for _ in 0..limit {
            pos = (pos.0 + facing.0, pos.1 + facing.1, pos.2 + facing.2);
            let game = &mut self.games[at];
            if game.command_mode(pos) != Some(Mode::Chain) {
                return;
            }
            let Some(mut data) = game.command_data(pos) else {
                return;
            };
            facing = towards(game.command_property(pos, "facing"));
            if !(data.powered || data.auto) {
                continue;
            }
            data.condition_met = game.condition_holds(pos);
            if !data.condition_met {
                if game.command_property(pos, "conditional") == "true" {
                    data.success = 0;
                }
                game.store_command(pos, &data, service);
                continue;
            }
            game.store_command(pos, &data, service);
            if !self.run_block(at, pos) {
                return;
            }
            self.games[at].command_signal(pos, service);
        }
        eprintln!("цепочка командных блоков длиннее {limit} и оборвана");
    }

    /// `performCommand`: `false`, если блок в этот тик уже выполнялся.
    fn run_block(&mut self, at: usize, pos: Pos) -> bool {
        let service = self.services[at];
        let game = &self.games[at];
        let Some(data) = game.command_data(pos) else {
            return false;
        };
        let now = game.game_time;
        if now == data.last_execution {
            return false;
        }
        if data.command.eq_ignore_ascii_case("searge") {
            let mut data = data;
            data.last_output = Some(Tag::String("#itzlipofutzli".to_string()));
            data.success = 1;
            self.games[at].store_command(pos, &data, service);
            return true;
        }
        let count = Arc::new(AtomicI32::new(0));
        let record: Record = Arc::default();
        if self.shared.rules.on(Rule::CommandBlocksWork) && !data.command.is_empty() {
            let facing = game.command_property(pos, "facing");
            let name = data.custom_name.as_ref().and_then(Tag::as_str);
            let source = Source {
                viewer: None,
                entity: None,
                player: None,
                level: 2,
                name: name.unwrap_or("@").to_string(),
                shown: data.custom_name.clone().map(Text::raw),
                game: at,
                position: [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5),
                rotation: (yaw_of(facing), 0.0),
                anchored: false,
                eye: 0.0,
                stores: vec![Sink::counter(count.clone())],
                forked: false,
                silent: false,
                remote: None,
                block: Some(record.clone()),
            };
            let line = data.command.strip_prefix('/').unwrap_or(&data.command);
            self.execute(&source, line);
        }
        // команда могла сломать или переписать сам блок
        let Some(mut after) = self.games[at].command_data(pos) else {
            return true;
        };
        after.success = count.load(Ordering::Relaxed);
        after.last_execution = if after.update_last { now } else { -1 };
        let said = record.lock().expect("вывод блока").take();
        after.last_output = said.filter(|_| after.track).map(|text| {
            Text::literal(clock()).append(text).tag()
        });
        self.games[at].store_command(pos, &after, service);
        true
    }
}
