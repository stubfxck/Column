//! `/function`, `/schedule`, `/return`, `/datapack` и `/reload`.

use column_worldgen::nbt::Tag;

use super::data::{Target, target};
use super::line::Line;
use super::nbt_path::Path;
use super::tree::{Step, Tree, Value};
use super::Command;

#[derive(Debug, Clone, PartialEq)]
pub enum FunctionCommand {
    /// Имя функции или тега с `#`.
    Call {
        name: String,
        arguments: Arguments,
    },
    Schedule {
        name: String,
        ticks: i32,
        /// `append` добавляет еще один вызов, `replace` заменяет прежние.
        append: bool,
    },
    Unschedule(String),
    Reload,
    Datapack(Datapack),
}

/// Доводы макросов.
#[derive(Debug, Clone, PartialEq)]
pub enum Arguments {
    None,
    Written(Tag),
    From {
        source: Target,
        path: Option<Path>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Return {
    Value(i32),
    Fail,
    Run(Box<Command>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Datapack {
    /// Только включенные (`true`), только остальные (`false`) или все.
    List(Option<bool>),
    Enable {
        name: String,
        at: Place,
    },
    Disable(String),
    Create {
        id: String,
        description: Tag,
    },
}

/// Куда в порядке наборов встает включенный.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Default,
    First,
    Last,
    Before(String),
    After(String),
}

pub(super) fn function(steps: &[Step]) -> FunctionCommand {
    let mut line = Line::new(steps, 1);
    let name = line.text();
    let arguments = if line.done() {
        Arguments::None
    } else if line.peek() == "arguments" {
        Arguments::Written(line.tag())
    } else {
        // `with`
        line.word();
        let source = target(&mut line);
        let path = line.optional().and_then(|value| match value {
            Value::Path(path) => Some(path.clone()),
            _ => None,
        });
        Arguments::From { source, path }
    };
    FunctionCommand::Call { name, arguments }
}

pub(super) fn schedule(steps: &[Step]) -> FunctionCommand {
    let mut line = Line::new(steps, 1);
    if line.word() == "clear" {
        return FunctionCommand::Unschedule(line.text());
    }
    let name = line.text();
    let ticks = line.int();
    let append = !line.done() && line.word() == "append";
    FunctionCommand::Schedule {
        name,
        ticks,
        append,
    }
}

pub(super) fn back(tree: &Tree, steps: &[Step]) -> Return {
    let mut line = Line::new(steps, 1);
    match line.peek() {
        "value" => Return::Value(line.int()),
        "fail" => Return::Fail,
        _ => {
            line.word();
            Return::Run(Box::new(super::build(tree, line.rest())))
        }
    }
}

pub(super) fn datapack(steps: &[Step]) -> FunctionCommand {
    let mut line = Line::new(steps, 1);
    let action = match line.word() {
        "list" => Datapack::List((!line.done()).then(|| line.word() == "enabled")),
        "disable" => Datapack::Disable(line.text()),
        "create" => Datapack::Create {
            id: line.text(),
            description: line.tag(),
        },
        _ => {
            let name = line.text();
            let at = if line.done() {
                Place::Default
            } else {
                match line.word() {
                    "first" => Place::First,
                    "last" => Place::Last,
                    "before" => Place::Before(line.text()),
                    _ => Place::After(line.text()),
                }
            };
            Datapack::Enable { name, at }
        }
    };
    FunctionCommand::Datapack(action)
}
