//! `scoreboard`, `team`, `teammsg`, `trigger` и `bossbar`.

use column_worldgen::nbt::Tag;

use super::tree::Step;
use super::{Message, Selector, Value, component, find, has, message, number, selector, text};
use crate::bossbar::{COLORS as BAR_COLORS, OVERLAYS};
use crate::scoreboard::{COLLISION, NumberFormat, VISIBILITY};

/// Кого называют там, где нужен участник табло.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    /// `*`: все, у кого есть счета.
    All,
    /// Имя или UUID; с `#` в начале это всегда только имя.
    Name(String),
    Selected(Selector),
}

/// Свойство цели, которое меняет `objectives modify`.
#[derive(Debug, Clone, PartialEq)]
pub enum Modify {
    Display(Tag),
    Hearts(bool),
    AutoUpdate(bool),
    Format(Option<NumberFormat>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScoreCommand {
    ListObjectives,
    Add {
        name: String,
        criteria: String,
        display: Option<Tag>,
    },
    Modify {
        objective: String,
        change: Modify,
    },
    Remove(String),
    SetDisplay {
        slot: usize,
        objective: Option<String>,
    },
    ListPlayers(Option<Holder>),
    Set {
        targets: Holder,
        objective: String,
        value: i32,
    },
    Get {
        target: Holder,
        objective: String,
    },
    Change {
        targets: Holder,
        objective: String,
        value: i32,
        remove: bool,
    },
    Reset {
        targets: Holder,
        objective: Option<String>,
    },
    Enable {
        targets: Holder,
        objective: String,
    },
    Name {
        targets: Holder,
        objective: String,
        name: Option<Tag>,
    },
    Format {
        targets: Holder,
        objective: String,
        format: Option<NumberFormat>,
    },
    Operation {
        targets: Holder,
        target: String,
        operation: String,
        sources: Holder,
        source: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TeamChange {
    Display(Tag),
    Color(Option<usize>),
    FriendlyFire(bool),
    SeeInvisibles(bool),
    NameTag(usize),
    DeathMessage(usize),
    Collision(usize),
    Prefix(Tag),
    Suffix(Tag),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TeamCommand {
    List(Option<String>),
    Add {
        name: String,
        display: Option<Tag>,
    },
    Remove(String),
    Empty(String),
    Join {
        team: String,
        members: Option<Holder>,
    },
    Leave(Holder),
    Modify {
        team: String,
        change: TeamChange,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarValue {
    Value,
    Max,
    Visible,
    Players,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BarChange {
    Name(Tag),
    Color(usize),
    Style(usize),
    Value(i32),
    Max(i32),
    Visible(bool),
    /// Без целей список пустеет.
    Players(Option<Selector>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum BarCommand {
    Add { id: String, name: Tag },
    Remove(String),
    List,
    Set { id: String, change: BarChange },
    Get { id: String, value: BarValue },
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoardCommand {
    Score(ScoreCommand),
    Team(TeamCommand),
    TeamMessage(Message),
    /// Цель и что с ней сделать: `true` записать значение, `false` прибавить.
    Trigger(String, Option<(bool, i32)>),
    Bar(BarCommand),
}

const ARGUMENT: &str = "довод есть в дереве";

fn holder(path: &[Step], name: &str) -> Holder {
    match find(path, name) {
        Some(Value::Holder(holder)) => holder.clone(),
        _ => unreachable!("{ARGUMENT}"),
    }
}

fn word(path: &[Step], name: &str) -> String {
    text(path, name).expect(ARGUMENT)
}

fn flag(path: &[Step], name: &str) -> bool {
    matches!(find(path, name), Some(Value::Bool(true)))
}

fn color(path: &[Step]) -> Option<usize> {
    match find(path, "value") {
        Some(&Value::Color(color)) => Some(color),
        _ => None,
    }
}

/// Вид чисел из веток `numberformat`; без ветки формат снимается.
fn format(path: &[Step]) -> Option<NumberFormat> {
    if has(path, "blank") {
        Some(NumberFormat::Blank)
    } else if has(path, "fixed") {
        component(path, "contents").map(NumberFormat::Fixed)
    } else if has(path, "styled") {
        component(path, "style").map(NumberFormat::Styled)
    } else {
        None
    }
}

pub(super) fn build(name: &str, path: &[Step]) -> BoardCommand {
    match name {
        "scoreboard" if path.get(1).is_some_and(|s| s.name == "objectives") => {
            BoardCommand::Score(objectives(path))
        }
        "scoreboard" => BoardCommand::Score(players(path)),
        "team" => BoardCommand::Team(team(path)),
        "teammsg" | "tm" => BoardCommand::TeamMessage(message(path, "message").expect(ARGUMENT)),
        "trigger" => {
            let value = number(path, "value").map(|v| (has(path, "set"), v));
            BoardCommand::Trigger(word(path, "objective"), value)
        }
        _ => BoardCommand::Bar(bossbar(path)),
    }
}

fn objectives(path: &[Step]) -> ScoreCommand {
    // третье слово называет действие, дальше идут доводы с любыми именами
    match path.get(2).map(|s| s.name) {
        Some("add") => ScoreCommand::Add {
            name: word(path, "objective"),
            criteria: match find(path, "criteria") {
                Some(Value::Criteria(name)) => name.clone(),
                _ => unreachable!("{ARGUMENT}"),
            },
            display: component(path, "displayName"),
        },
        Some("modify") => {
            let change = match path.get(4).map(|s| s.name) {
                Some("displayname") => {
                    Modify::Display(component(path, "displayName").expect(ARGUMENT))
                }
                Some("rendertype") => Modify::Hearts(has(path, "hearts")),
                Some("displayautoupdate") => Modify::AutoUpdate(flag(path, "value")),
                _ => Modify::Format(format(path)),
            };
            ScoreCommand::Modify {
                objective: word(path, "objective"),
                change,
            }
        }
        Some("remove") => ScoreCommand::Remove(word(path, "objective")),
        Some("setdisplay") => ScoreCommand::SetDisplay {
            slot: match find(path, "slot") {
                Some(&Value::Slot(slot)) => slot,
                _ => unreachable!("{ARGUMENT}"),
            },
            objective: text(path, "objective"),
        },
        _ => ScoreCommand::ListObjectives,
    }
}

fn players(path: &[Step]) -> ScoreCommand {
    let targets = || holder(path, "targets");
    let objective = || word(path, "objective");
    match path.get(2).map(|s| s.name) {
        Some("set") => ScoreCommand::Set {
            targets: targets(),
            objective: objective(),
            value: number(path, "score").expect(ARGUMENT),
        },
        Some("get") => ScoreCommand::Get {
            target: holder(path, "target"),
            objective: objective(),
        },
        Some(word @ ("add" | "remove")) => ScoreCommand::Change {
            targets: targets(),
            objective: objective(),
            value: number(path, "score").expect(ARGUMENT),
            remove: word == "remove",
        },
        Some("reset") => ScoreCommand::Reset {
            targets: targets(),
            objective: text(path, "objective"),
        },
        Some("enable") => ScoreCommand::Enable {
            targets: targets(),
            objective: objective(),
        },
        Some("display") if path.get(3).is_some_and(|s| s.name == "name") => ScoreCommand::Name {
            targets: targets(),
            objective: objective(),
            name: component(path, "name"),
        },
        Some("display") => ScoreCommand::Format {
            targets: targets(),
            objective: objective(),
            format: format(path),
        },
        Some("operation") => ScoreCommand::Operation {
            targets: targets(),
            target: word(path, "targetObjective"),
            operation: match find(path, "operation") {
                Some(Value::Operation(op)) => op.clone(),
                _ => unreachable!("{ARGUMENT}"),
            },
            sources: holder(path, "source"),
            source: word(path, "sourceObjective"),
        },
        _ => ScoreCommand::ListPlayers(match find(path, "target") {
            Some(Value::Holder(holder)) => Some(holder.clone()),
            _ => None,
        }),
    }
}

fn team(path: &[Step]) -> TeamCommand {
    let name = || word(path, "team");
    let listed = |names: &[&str]| names.iter().position(|n| has(path, n)).unwrap_or(0);
    match path.get(1).map(|s| s.name) {
        Some("add") => TeamCommand::Add {
            name: name(),
            display: component(path, "displayName"),
        },
        Some("remove") => TeamCommand::Remove(name()),
        Some("empty") => TeamCommand::Empty(name()),
        Some("join") => TeamCommand::Join {
            team: name(),
            members: match find(path, "members") {
                Some(Value::Holder(holder)) => Some(holder.clone()),
                _ => None,
            },
        },
        Some("leave") => TeamCommand::Leave(holder(path, "members")),
        Some("modify") => {
            let text = |part| component(path, part).expect(ARGUMENT);
            let change = match path.get(3).map(|s| s.name) {
                Some("displayName") => TeamChange::Display(text("displayName")),
                Some("color") => TeamChange::Color(color(path)),
                Some("friendlyFire") => TeamChange::FriendlyFire(flag(path, "allowed")),
                Some("seeFriendlyInvisibles") => TeamChange::SeeInvisibles(flag(path, "allowed")),
                Some("nametagVisibility") => TeamChange::NameTag(listed(&VISIBILITY)),
                Some("deathMessageVisibility") => TeamChange::DeathMessage(listed(&VISIBILITY)),
                Some("collisionRule") => TeamChange::Collision(listed(&COLLISION)),
                Some("prefix") => TeamChange::Prefix(text("prefix")),
                _ => TeamChange::Suffix(text("suffix")),
            };
            TeamCommand::Modify {
                team: name(),
                change,
            }
        }
        _ => TeamCommand::List(text(path, "team")),
    }
}

fn bossbar(path: &[Step]) -> BarCommand {
    let id = || word(path, "id");
    let name = || component(path, "name").expect(ARGUMENT);
    match path.get(1).map(|s| s.name) {
        Some("add") => BarCommand::Add {
            id: id(),
            name: name(),
        },
        Some("remove") => BarCommand::Remove(id()),
        Some("set") => {
            let value = |part| number(path, part).expect(ARGUMENT);
            let change = match path.get(3).map(|s| s.name) {
                Some("name") => BarChange::Name(name()),
                Some("color") => {
                    let color = BAR_COLORS.iter().position(|c| has(path, c));
                    BarChange::Color(color.expect(ARGUMENT))
                }
                Some("style") => {
                    let style = OVERLAYS.iter().position(|o| has(path, o));
                    BarChange::Style(style.expect(ARGUMENT))
                }
                Some("value") => BarChange::Value(value("value")),
                Some("max") => BarChange::Max(value("max")),
                Some("visible") => BarChange::Visible(flag(path, "visible")),
                _ => BarChange::Players(selector(path, "targets")),
            };
            BarCommand::Set { id: id(), change }
        }
        Some("get") => {
            let value = match path.get(3).map(|s| s.name) {
                Some("value") => BarValue::Value,
                Some("max") => BarValue::Max,
                Some("visible") => BarValue::Visible,
                _ => BarValue::Players,
            };
            BarCommand::Get { id: id(), value }
        }
        _ => BarCommand::List,
    }
}
