//! Служебные команды: `version`, `setidletimeout`, `transfer`, `random`, `stopwatch`.

use super::tree::Step;
use super::{Command, Selector};
use super::{find, has, number, selector, text};
use crate::command::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum ServerCommand {
    Version,
    /// Минуты простоя; ноль отключает.
    IdleTimeout(i32),
    Transfer(String, u16, Option<Selector>),
    Random(RandomAction),
    Stopwatch(String, Watch),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RandomAction {
    /// Число из промежутка: объявить ли всем и из какой последовательности.
    Draw {
        range: (Option<i32>, Option<i32>),
        sequence: Option<String>,
        announce: bool,
    },
    /// Начать последовательность заново, без имени все.
    Reset {
        sequence: Option<String>,
        /// Соль, учитывать ли зерно мира и имя.
        seed: Option<(i32, bool, bool)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Watch {
    Create,
    Query(f64),
    Restart,
    Remove,
}

pub(super) fn build(name: &str, path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    Command::Server(match name {
        "version" => ServerCommand::Version,
        "setidletimeout" => {
            ServerCommand::IdleTimeout(number(path, "minutes").expect(ARGUMENT))
        }
        "transfer" => ServerCommand::Transfer(
            text(path, "hostname").expect(ARGUMENT),
            number(path, "port").map_or(25565, |p| p as u16),
            selector(path, "players"),
        ),
        "random" if has(path, "reset") => {
            let flag = |name| !matches!(find(path, name), Some(Value::Bool(false)));
            let seed = number(path, "seed")
                .map(|salt| (salt, flag("includeWorldSeed"), flag("includeSequenceId")));
            ServerCommand::Random(RandomAction::Reset {
                sequence: text(path, "sequence"),
                seed,
            })
        }
        "random" => ServerCommand::Random(RandomAction::Draw {
            range: match find(path, "range") {
                Some(&Value::Range(min, max)) => (min, max),
                _ => unreachable!("{ARGUMENT}"),
            },
            sequence: text(path, "sequence"),
            announce: has(path, "roll"),
        }),
        "stopwatch" => {
            let watch = if has(path, "create") {
                Watch::Create
            } else if has(path, "restart") {
                Watch::Restart
            } else if has(path, "remove") {
                Watch::Remove
            } else {
                let scale = match find(path, "scale") {
                    Some(&Value::Double(v)) => v,
                    _ => 1.0,
                };
                Watch::Query(scale)
            };
            ServerCommand::Stopwatch(text(path, "id").expect(ARGUMENT), watch)
        }
        _ => unreachable!("команда {name} есть в дереве"),
    })
}
