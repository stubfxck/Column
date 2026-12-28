//! Команды над миром: `clone`, `fillbiome`, `forceload`, `spreadplayers`, `tick`, `worldborder`.

use super::tree::Step;
use super::{BlockFilter, Command, Coords, Selector};
use super::{coords, find, has, number, selector, text};
use crate::command::Value;
#[derive(Debug, Clone, PartialEq)]
pub enum WorldCommand {
    Border(Border),
    Tick(Tick),
    Force(Force),
    Clone(Box<CloneArea>),
    FillBiome {
        from: Coords,
        to: Coords,
        biome: String,
        /// Биом или `#тег`, который заменять.
        filter: Option<String>,
    },
    Spread(Spread),
    Locate(Locate),
}

/// Что ищет `locate`: имя или `#тег`.
#[derive(Debug, Clone, PartialEq)]
pub enum Locate {
    Structure(String),
    Biome(String),
    Poi(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CloneArea {
    /// Измерения источника и приемника; `None` то, где стоит вызвавший.
    pub source: Option<String>,
    pub target: Option<String>,
    pub begin: Coords,
    pub end: Coords,
    pub destination: Coords,
    pub filter: CloneFilter,
    pub mode: CloneMode,
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CloneFilter {
    All,
    Masked,
    Blocks(BlockFilter),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloneMode {
    Normal,
    Force,
    Move,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spread {
    pub center: Coords,
    pub distance: f32,
    pub range: f32,
    /// `under`: выше этой высоты не ставить.
    pub max_height: Option<i32>,
    pub teams: bool,
    pub targets: Selector,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Border {
    /// Прибавить к стороне: без срока сразу, иначе за остаток прежнего и еще столько тиков.
    Add(f64, Option<i64>),
    Set(f64, i64),
    Center(Coords),
    DamageAmount(f32),
    DamageBuffer(f32),
    Get,
    WarningDistance(i32),
    WarningTime(i32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tick {
    Query,
    Rate(f32),
    Step(i32),
    StopStepping,
    Sprint(i32),
    StopSprinting,
    Freeze(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Force {
    /// Два угла по горизонтали; `true` держать, `false` отпустить.
    Change(Coords, Coords, bool),
    RemoveAll,
    List,
    Query(Coords),
}

pub(super) fn build(name: &str, path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    let time = || number(path, "time");
    let size = || match find(path, "distance") {
        Some(&Value::Double(v)) => v,
        _ => unreachable!("{ARGUMENT}"),
    };
    let float = |name| match find(path, name) {
        Some(&Value::Float(v)) => v,
        _ => unreachable!("{ARGUMENT}"),
    };
    let ticks = || i64::from(time().unwrap_or(0));
    let at = |name| coords(path, name).expect(ARGUMENT);
    Command::World(match name {
        "clone" => WorldCommand::Clone(Box::new(CloneArea {
            source: text(path, "sourceDimension"),
            target: text(path, "targetDimension"),
            begin: at("begin"),
            end: at("end"),
            destination: at("destination"),
            filter: match find(path, "filter") {
                Some(Value::Filter(filter)) => CloneFilter::Blocks(filter.clone()),
                _ if has(path, "masked") => CloneFilter::Masked,
                _ => CloneFilter::All,
            },
            mode: if has(path, "force") {
                CloneMode::Force
            } else if has(path, "move") {
                CloneMode::Move
            } else {
                CloneMode::Normal
            },
            strict: has(path, "strict"),
        })),
        "fillbiome" => WorldCommand::FillBiome {
            from: at("from"),
            to: at("to"),
            biome: text(path, "biome").expect(ARGUMENT),
            filter: text(path, "filter"),
        },
        "locate" => WorldCommand::Locate(match () {
            () if has(path, "structure") => {
                Locate::Structure(text(path, "structure").expect(ARGUMENT))
            }
            () if has(path, "biome") => Locate::Biome(text(path, "biome").expect(ARGUMENT)),
            () => Locate::Poi(text(path, "poi").expect(ARGUMENT)),
        }),
        "spreadplayers" => WorldCommand::Spread(Spread {
            center: at("center"),
            distance: float("spreadDistance"),
            range: float("maxRange"),
            max_height: number(path, "maxHeight"),
            teams: matches!(find(path, "respectTeams"), Some(Value::Bool(true))),
            targets: selector(path, "targets").expect(ARGUMENT),
        }),
        "worldborder" => WorldCommand::Border(if has(path, "add") {
            Border::Add(size(), time().map(i64::from))
        } else if has(path, "set") {
            Border::Set(size(), ticks())
        } else if has(path, "center") {
            Border::Center(coords(path, "pos").expect(ARGUMENT))
        } else if has(path, "amount") {
            Border::DamageAmount(float("damagePerBlock"))
        } else if has(path, "buffer") {
            Border::DamageBuffer(float("distance"))
        } else if has(path, "get") {
            Border::Get
        } else if has(path, "time") {
            Border::WarningTime(time().expect(ARGUMENT))
        } else {
            Border::WarningDistance(number(path, "distance").expect(ARGUMENT))
        }),
        "tick" => WorldCommand::Tick(if has(path, "query") {
            Tick::Query
        } else if has(path, "rate") {
            Tick::Rate(float("rate"))
        } else if has(path, "step") {
            if has(path, "stop") {
                Tick::StopStepping
            } else {
                Tick::Step(time().unwrap_or(1))
            }
        } else if has(path, "sprint") {
            if has(path, "stop") {
                Tick::StopSprinting
            } else {
                Tick::Sprint(time().expect(ARGUMENT))
            }
        } else {
            Tick::Freeze(!has(path, "unfreeze"))
        }),
        "forceload" => {
            let corner = |name| coords(path, name);
            WorldCommand::Force(if has(path, "query") {
                corner("pos").map_or(Force::List, Force::Query)
            } else if has(path, "all") {
                Force::RemoveAll
            } else {
                let from = corner("from").expect(ARGUMENT);
                let to = corner("to").unwrap_or_else(|| from.clone());
                Force::Change(from, to, has(path, "add"))
            })
        }
        _ => unreachable!("команда {name} есть в дереве"),
    })
}
