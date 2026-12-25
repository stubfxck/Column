//! Команды над миром: `forceload`, `tick`, `worldborder`.

use super::tree::Step;
use super::{Command, Coords};
use super::{coords, find, has, number};
use crate::command::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum WorldCommand {
    Border(Border),
    Tick(Tick),
    Force(Force),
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
    Command::World(match name {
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
