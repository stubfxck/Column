//! `/function`, `/schedule`, `/datapack`, `/reload` и функции тегов `load` и `tick`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::queue::{Commands, Consumer, FUNCTION_LEVEL, Task};
use super::{Dimensions, Outcome, Source, error, number, translate};
use crate::command::function::{Arguments, Datapack, FunctionCommand, Place};
use crate::datapacks::VANILLA;
use crate::functions::{Function, Library};

const LOAD: &str = "minecraft:load";
const TICK: &str = "minecraft:tick";

/// Имена через запятую.
fn listed<'a>(names: impl Iterator<Item = &'a str>) -> Text {
    Text::literal(names.collect::<Vec<_>>().join(", "))
}

fn pack_link(id: &str, enabled: bool) -> Text {
    let color = if enabled { "green" } else { "gray" };
    Text::literal(format!("[{id}]")).colored(color)
}

impl Dimensions<'_, '_> {
    pub(super) fn function_command(
        &mut self,
        source: &Source,
        command: FunctionCommand,
    ) -> Outcome {
        match command {
            FunctionCommand::Call { name, arguments } => {
                self.call_function(source, &name, arguments)
            }
            FunctionCommand::Schedule {
                name,
                ticks,
                append,
            } => self.schedule_function(source, &name, ticks, append),
            FunctionCommand::Unschedule(name) => {
                let count = self.schedule.remove(&name);
                if count == 0 {
                    let args = vec![name.into()];
                    return Err(translate("commands.schedule.cleared.failure", args));
                }
                let count = count as i32;
                let args = vec![number(count), name.into()];
                self.report(source, translate("commands.schedule.cleared.success", args));
                Ok(count)
            }
            FunctionCommand::Reload => {
                self.report(source, error("commands.reload.success"));
                self.packs.scan();
                self.load_library();
                Ok(0)
            }
            FunctionCommand::Datapack(action) => self.datapack(source, action),
        }
    }

    /// Ставит функции в очередь; о результате доложат они сами.
    fn call_function(&mut self, source: &Source, name: &str, arguments: Arguments) -> Outcome {
        let returning = self.queue.returning;
        let functions = self.library.find(name)?;
        if functions.is_empty() {
            let args = vec![name.trim_start_matches('#').to_string().into()];
            return Err(translate("commands.function.scheduled.no_functions", args));
        }
        let arguments = self.macro_arguments(source, arguments)?;
        let ids = functions.iter().map(|f| f.id.as_str());
        let key = match functions.len() {
            1 => "commands.function.scheduled.single",
            _ => "commands.function.scheduled.multiple",
        };
        self.report(source, translate(key, vec![listed(ids)]));

        let caller = Rc::new(source.clone());
        let mut inner = source.clone();
        inner.silent = true;
        inner.level = inner.level.max(FUNCTION_LEVEL);
        inner.stores = Vec::new();
        inner.forked = false;
        let several = functions.len() > 1;
        let total = (several && !returning && !source.stores.is_empty())
            .then(|| Rc::new(RefCell::new(None)));
        let parent = returning.then(|| Rc::new(self.queue.frame().returns.clone()));
        for function in functions {
            let commands = self.instantiate(&function, arguments.as_ref())?;
            let own_stores = returning || !several;
            let returns = Consumer {
                stores: if own_stores {
                    source.stores.clone()
                } else {
                    Vec::new()
                },
                announce: (!source.silent).then(|| (Rc::clone(&caller), function.id.clone())),
                total: total.clone(),
                pass: None,
                parent: parent.clone(),
            };
            self.queue.next(Task::Call {
                commands,
                source: Box::new(inner.clone()),
                returns,
                own: returning,
            });
        }
        if returning {
            self.queue.next(Task::Fallthrough);
        }
        if let Some(total) = total {
            let stores = source.stores.clone();
            self.queue.next(Task::Total { stores, total });
        }
        self.deferred = true;
        Ok(0)
    }

    pub(super) fn instantiate(
        &self,
        function: &Function,
        arguments: Option<&Tag>,
    ) -> Result<Commands, Text> {
        let parse = |line: &str| self.parse_line(line);
        function
            .instantiate(arguments, &parse)
            .map(Arc::new)
            .map_err(|reason| {
                let args = vec![function.id.clone().into(), reason];
                translate("commands.function.instantiationFailure", args)
            })
    }

    fn macro_arguments(
        &mut self,
        source: &Source,
        arguments: Arguments,
    ) -> Result<Option<Tag>, Text> {
        Ok(match arguments {
            Arguments::None => None,
            Arguments::Written(tag) => Some(tag),
            Arguments::From {
                source: target,
                path,
            } => {
                let holder = self.data_holder(source, &target)?;
                let data = self.read_data(&holder);
                let Some(path) = path else {
                    return Ok(Some(data));
                };
                let found = path.get(&data).map_err(|missing| {
                    let args = vec![missing.into()];
                    translate("arguments.nbtpath.nothing_found", args)
                })?;
                let [tag] = found.as_slice() else {
                    return Err(error("commands.data.get.multiple"));
                };
                let tag: &Tag = tag;
                if !matches!(tag, Tag::Compound(_)) {
                    let args = vec![kind_name(tag).to_string().into()];
                    let key = "commands.function.error.argument_not_compound";
                    return Err(translate(key, args));
                }
                Some(tag.clone())
            }
        })
    }

    fn schedule_function(
        &mut self,
        source: &Source,
        name: &str,
        ticks: i32,
        append: bool,
    ) -> Outcome {
        let functions = self.library.find(name)?;
        if ticks == 0 {
            return Err(error("commands.schedule.same_tick"));
        }
        let tag = name.starts_with('#');
        if !tag && functions.iter().any(|f| f.is_macro()) {
            return Err(error("commands.schedule.macro"));
        }
        let time = self.games[0].game_time + i64::from(ticks);
        self.schedule.add(name, time, append);
        let key = match tag {
            true => "commands.schedule.created.tag",
            false => "commands.schedule.created.function",
        };
        let shown = name.trim_start_matches('#').to_string();
        let args = vec![shown.into(), number(ticks), number(time)];
        self.report(source, translate(key, args));
        Ok((time.rem_euclid(i64::from(i32::MAX))) as i32)
    }

    fn datapack(&mut self, source: &Source, action: Datapack) -> Outcome {
        match action {
            Datapack::List(only) => {
                let mut total = 0;
                if only != Some(false) {
                    total += self.list_packs(source, true);
                }
                if only != Some(true) {
                    total += self.list_packs(source, false);
                }
                Ok(total)
            }
            Datapack::Enable { name, at } => {
                self.known_pack(&name)?;
                if self.packs.enabled.contains(&name) {
                    let args = vec![name.into()];
                    return Err(translate("commands.datapack.enable.failed", args));
                }
                let position = |of: &str| -> Result<usize, Text> {
                    let found = self.packs.enabled.iter().position(|p| p == of);
                    found.ok_or_else(|| {
                        let args = vec![of.to_string().into()];
                        translate("commands.datapack.disable.failed", args)
                    })
                };
                let index = match &at {
                    Place::Default | Place::Last => self.packs.enabled.len(),
                    Place::First => 0,
                    Place::Before(other) => position(other)?,
                    Place::After(other) => position(other)? + 1,
                };
                let link = pack_link(&name, true);
                self.report(source, translate("commands.datapack.modify.enable", vec![link]));
                self.packs.disabled.retain(|p| *p != name);
                self.packs.enabled.insert(index, name);
                Ok(self.packs_changed())
            }
            Datapack::Disable(name) => {
                self.known_pack(&name)?;
                if !self.packs.enabled.contains(&name) {
                    let args = vec![name.into()];
                    return Err(translate("commands.datapack.disable.failed", args));
                }
                let link = pack_link(&name, false);
                self.report(source, translate("commands.datapack.modify.disable", vec![link]));
                self.packs.enabled.retain(|p| *p != name);
                if name != VANILLA {
                    self.packs.disabled.push(name);
                }
                Ok(self.packs_changed())
            }
            Datapack::Create { id, description } => self.create_pack(source, &id, &description),
        }
    }

    fn known_pack(&self, name: &str) -> Result<(), Text> {
        if self.packs.known(name) {
            return Ok(());
        }
        let args = vec![name.to_string().into()];
        Err(translate("commands.datapack.unknown", args))
    }

    fn list_packs(&mut self, source: &Source, enabled: bool) -> i32 {
        if !enabled {
            self.packs.scan();
        }
        let chosen: Vec<&str> = match enabled {
            true => self.packs.enabled.iter().map(String::as_str).collect(),
            false => self
                .packs
                .ids()
                .filter(|id| !self.packs.enabled.iter().any(|p| p == id))
                .collect(),
        };
        let kind = if enabled { "enabled" } else { "available" };
        let count = chosen.len() as i32;
        let text = if chosen.is_empty() {
            error(&format!("commands.datapack.list.{kind}.none"))
        } else {
            let mut list = Text::literal("");
            for (i, id) in chosen.iter().enumerate() {
                if i > 0 {
                    list = list.append(Text::literal(", "));
                }
                list = list.append(pack_link(id, enabled));
            }
            let key = format!("commands.datapack.list.{kind}.success");
            translate(&key, vec![number(count), list])
        };
        self.tell(source, text);
        count
    }

    /// Порядок наборов сменился: запомнить и перечитать.
    fn packs_changed(&mut self) -> i32 {
        self.load_library();
        if let Some(saved) = self.saved {
            let lists = (&self.packs.enabled, &self.packs.disabled);
            if let Err(e) = saved.dir.save_data_packs(lists.0, lists.1) {
                eprintln!("порядок наборов данных не сохранен: {e}");
            }
        }
        self.packs.enabled.len() as i32
    }

    fn create_pack(&mut self, source: &Source, id: &str, description: &Tag) -> Outcome {
        let failed = |key: &str| translate(key, vec![id.to_string().into()]);
        let portable = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
        if id.is_empty() || id == "." || id == ".." || !id.chars().all(portable) {
            return Err(failed("commands.datapack.create.invalid_name"));
        }
        let Some(folder) = self.packs.folder() else {
            return Err(failed("commands.datapack.create.io_failure"));
        };
        let pack = folder.join(id);
        if pack.exists() {
            return Err(failed("commands.datapack.create.already_exists"));
        }
        let meta = serde_json::json!({
            "pack": {
                "description": plain_json(description),
                "min_format": [107, 1],
                "max_format": [107, 1],
            }
        });
        let written = std::fs::create_dir_all(pack.join("data"))
            .and_then(|()| std::fs::write(pack.join("pack.mcmeta"), format!("{meta:#}")));
        if written.is_err() {
            return Err(failed("commands.datapack.create.io_failure"));
        }
        self.report(source, failed("commands.datapack.create.success"));
        Ok(1)
    }

    /// Перечитывает функции включенных наборов; тег `load` пойдет на следующем тике.
    pub(in crate::game) fn load_library(&mut self) {
        let active = self.packs.active();
        let parse = |line: &str| self.parse_line(line);
        let (library, broken) = Library::load(&active, &parse);
        for problem in broken {
            eprintln!("функция не загружена: {problem}");
        }
        self.library = library;
        self.reloaded = true;
    }

    /// Начало тика: `load` после перезагрузки и `tick`.
    pub(in crate::game) fn run_tick_functions(&mut self) {
        if std::mem::take(&mut self.reloaded) {
            self.run_tag(LOAD);
        }
        self.run_tag(TICK);
    }

    /// Вызовы `/schedule`, чье время пришло.
    pub(in crate::game) fn run_scheduled(&mut self) {
        let now = self.games[0].game_time;
        for name in self.schedule.due(now) {
            match name.strip_prefix('#') {
                Some(tag) => self.run_tag(tag),
                None => {
                    if let Some(function) = self.library.functions.get(&name).cloned() {
                        self.run_from_server(&function);
                    }
                }
            }
        }
    }

    fn run_tag(&mut self, tag: &str) {
        let Some(ids) = self.library.tags.get(tag) else {
            return;
        };
        let found = |id: &String| self.library.functions.get(id).cloned();
        let functions: Vec<Arc<Function>> = ids.iter().filter_map(found).collect();
        for function in functions {
            self.run_from_server(&function);
        }
    }

    /// Вызов от имени самого сервера: молча, со своим счетом команд.
    fn run_from_server(&mut self, function: &Function) {
        // макрос без доводов сервер вызвать не может
        let Ok(commands) = self.instantiate(function, None) else {
            return;
        };
        let mut source = self.console_source();
        source.level = FUNCTION_LEVEL;
        source.silent = true;
        self.drain(Task::Call {
            commands,
            source: Box::new(source),
            returns: Consumer::default(),
            own: false,
        });
    }
}

/// Имя вида тега, как в `TagType.getName`.
fn kind_name(tag: &Tag) -> &'static str {
    match tag {
        Tag::Byte(_) => "BYTE",
        Tag::Short(_) => "SHORT",
        Tag::Int(_) => "INT",
        Tag::Long(_) => "LONG",
        Tag::Float(_) => "FLOAT",
        Tag::Double(_) => "DOUBLE",
        Tag::ByteArray(_) => "BYTE[]",
        Tag::String(_) => "STRING",
        Tag::List(_) => "LIST",
        Tag::Compound(_) => "COMPOUND",
        Tag::IntArray(_) => "INT[]",
        Tag::LongArray(_) => "LONG[]",
    }
}

/// Текстовый компонент из SNBT в JSON.
fn plain_json(tag: &Tag) -> serde_json::Value {
    use serde_json::Value;
    match tag {
        Tag::Byte(v) => Value::Bool(*v != 0),
        Tag::Short(v) => Value::from(*v),
        Tag::Int(v) => Value::from(*v),
        Tag::Long(v) => Value::from(*v),
        Tag::Float(v) => Value::from(f64::from(*v)),
        Tag::Double(v) => Value::from(*v),
        Tag::String(v) => Value::String(v.clone()),
        Tag::List(v) => Value::Array(v.iter().map(plain_json).collect()),
        Tag::Compound(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), plain_json(value)))
                .collect(),
        ),
        Tag::ByteArray(v) => v.iter().copied().collect(),
        Tag::IntArray(v) => v.iter().copied().collect(),
        Tag::LongArray(v) => v.iter().copied().collect(),
    }
}
