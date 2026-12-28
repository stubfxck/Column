//! `/data` (`DataCommands`): что читают и меняют.

use column_worldgen::nbt::Tag;

use super::line::Line;
use super::nbt_path::Path;
use super::tree::Step;
use super::{Coords, Selector, Value};

/// Чьи данные: сущности блока, сущности или общего хранилища.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Block(Coords),
    Entity(Selector),
    Storage(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum DataCommand {
    Get {
        target: Target,
        path: Option<Path>,
        scale: Option<f64>,
    },
    Merge {
        target: Target,
        nbt: Tag,
    },
    Remove {
        target: Target,
        path: Path,
    },
    Modify {
        target: Target,
        path: Path,
        change: Change,
        from: Origin,
    },
}

/// Что сделать с найденным по пути.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Insert(i32),
    Prepend,
    Append,
    Set,
    Merge,
}

/// Откуда берут новые значения.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    Value(Tag),
    From {
        source: Target,
        path: Option<Path>,
    },
    /// Те же значения строками, можно взять только часть строки.
    Text {
        source: Target,
        path: Option<Path>,
        start: Option<i32>,
        end: Option<i32>,
    },
}

/// `block <pos>`, `entity <target>` или `storage <id>`.
pub(super) fn target(line: &mut Line) -> Target {
    match line.word() {
        "block" => Target::Block(line.coords()),
        "entity" => Target::Entity(line.selector()),
        _ => Target::Storage(line.text()),
    }
}

fn path(value: Option<&Value>) -> Option<Path> {
    match value {
        Some(Value::Path(path)) => Some(path.clone()),
        _ => None,
    }
}

fn int(value: Option<&Value>) -> Option<i32> {
    match value {
        Some(&Value::Int(value)) => Some(value),
        _ => None,
    }
}

pub(super) fn build(steps: &[Step]) -> DataCommand {
    let mut line = Line::new(steps, 1);
    let action = line.word();
    let target = target(&mut line);
    match action {
        "get" => {
            let path = path(line.optional());
            let scale = match line.optional() {
                Some(&Value::Double(scale)) => Some(scale),
                _ => None,
            };
            DataCommand::Get {
                target,
                path,
                scale,
            }
        }
        "merge" => DataCommand::Merge {
            target,
            nbt: line.tag(),
        },
        "remove" => DataCommand::Remove {
            target,
            path: line.path(),
        },
        _ => {
            let path_to = line.path();
            let change = match line.word() {
                "insert" => Change::Insert(line.int()),
                "prepend" => Change::Prepend,
                "append" => Change::Append,
                "set" => Change::Set,
                _ => Change::Merge,
            };
            let from = match line.word() {
                "value" => Origin::Value(line.tag()),
                "from" => Origin::From {
                    source: self::target(&mut line),
                    path: path(line.optional()),
                },
                _ => Origin::Text {
                    source: self::target(&mut line),
                    path: path(line.optional()),
                    start: int(line.optional()),
                    end: int(line.optional()),
                },
            };
            DataCommand::Modify {
                target,
                path: path_to,
                change,
                from,
            }
        }
    }
}
