//! `/execute` (`ExecuteCommand`): подкоманды по порядку и то, чем цепочка кончается.

use column_worldgen::features::level::Heightmap;

use super::board::Holder;
use super::data::{self, Target};
use super::line::Line;
use super::nbt_path::Path;
use super::tree::{Step, Tree};
use super::{BlockFilter, Command, Coord, Coords, ItemFilter, Selector, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Chain {
    pub stages: Vec<Stage>,
    pub tail: Tail,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tail {
    Run(Box<Command>),
    /// Условие без `run`: команда сама говорит, прошло ли оно.
    Check { expected: bool, condition: Condition },
}

/// Подкоманда, меняющая того, от чьего имени пойдет остальное.
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Test { expected: bool, condition: Condition },
    As(Selector),
    At(Selector),
    /// `result` или `success` и куда записать.
    Store { result: bool, sink: Store },
    Positioned(Coords),
    PositionedAs(Selector),
    PositionedOver(Heightmap),
    Rotated(Coord, Coord),
    RotatedAs(Selector),
    /// Кому в лицо смотреть: `true` это глаза.
    FacingEntity(Selector, bool),
    Facing(Coords),
    Align([bool; 3]),
    Anchored(bool),
    In(String),
    Summon(String),
    On(Relation),
}

impl Stage {
    /// Ветвящаяся подкоманда (`fork`): после нее ошибки молчат.
    pub fn forks(&self) -> bool {
        matches!(
            self,
            Self::Test { .. }
                | Self::As(_)
                | Self::At(_)
                | Self::PositionedAs(_)
                | Self::RotatedAs(_)
                | Self::FacingEntity(..)
                | Self::On(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Store {
    Score {
        targets: Holder,
        objective: String,
    },
    /// Значение или предел полосы.
    Bar {
        id: String,
        max: bool,
    },
    /// Число этого вида по пути, умноженное на `scale`.
    Data {
        target: Target,
        path: Path,
        kind: Number,
        scale: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    Byte,
    Short,
    Int,
    Long,
    Float,
    Double,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Block {
        pos: Coords,
        filter: BlockFilter,
    },
    Biome {
        pos: Coords,
        biome: String,
    },
    Loaded(Coords),
    Dimension(String),
    Score {
        target: Holder,
        objective: String,
        test: Comparison,
    },
    Blocks {
        begin: Coords,
        end: Coords,
        destination: Coords,
        masked: bool,
    },
    Entity(Selector),
    /// Функции живут в наборах данных.
    Function(String),
    EntityItems {
        entities: Selector,
        slots: Vec<u32>,
        filter: ItemFilter,
    },
    BlockItems {
        pos: Coords,
        slots: Vec<u32>,
        filter: ItemFilter,
    },
    /// Секундомер показывает время в этих пределах.
    Stopwatch {
        id: String,
        min: Option<f64>,
        max: Option<f64>,
    },
    Data {
        target: Target,
        path: Path,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Comparison {
    /// `=`, `<`, `<=`, `>` или `>=` со счетом другого.
    Other {
        op: &'static str,
        source: Holder,
        objective: String,
    },
    Matches(Option<i32>, Option<i32>),
}

/// `on <связь>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Owner,
    Leasher,
    Target,
    Attacker,
    Vehicle,
    Controller,
    Origin,
    Passengers,
}

fn slots(line: &mut Line) -> Vec<u32> {
    match line.value() {
        Value::Slots(slots) => slots.clone(),
        _ => unreachable!("места есть в дереве"),
    }
}

fn item_filter(line: &mut Line) -> ItemFilter {
    match line.value() {
        Value::ItemFilter(filter) => filter.clone(),
        _ => unreachable!("предмет есть в дереве"),
    }
}

fn condition(line: &mut Line) -> Condition {
    match line.word() {
        "block" => {
            let pos = line.coords();
            let filter = match line.value() {
                Value::Filter(filter) => filter.clone(),
                _ => unreachable!("блок есть в дереве"),
            };
            Condition::Block { pos, filter }
        }
        "biome" => Condition::Biome {
            pos: line.coords(),
            biome: line.text(),
        },
        "loaded" => Condition::Loaded(line.coords()),
        "dimension" => Condition::Dimension(line.text()),
        "score" => {
            let target = line.holder();
            let objective = line.text();
            let test = match line.word() {
                "matches" => match line.value() {
                    &Value::Range(min, max) => Comparison::Matches(min, max),
                    _ => unreachable!("промежуток есть в дереве"),
                },
                op => Comparison::Other {
                    op,
                    source: line.holder(),
                    objective: line.text(),
                },
            };
            Condition::Score {
                target,
                objective,
                test,
            }
        }
        "blocks" => Condition::Blocks {
            begin: line.coords(),
            end: line.coords(),
            destination: line.coords(),
            masked: line.word() == "masked",
        },
        "entity" => Condition::Entity(line.selector()),
        "function" => Condition::Function(line.text()),
        "items" => match line.word() {
            "entity" => Condition::EntityItems {
                entities: line.selector(),
                slots: slots(line),
                filter: item_filter(line),
            },
            _ => Condition::BlockItems {
                pos: line.coords(),
                slots: slots(line),
                filter: item_filter(line),
            },
        },
        "stopwatch" => {
            let id = line.text();
            match line.value() {
                &Value::Seconds(min, max) => Condition::Stopwatch { id, min, max },
                _ => unreachable!("промежуток есть в дереве"),
            }
        }
        "data" => Condition::Data {
            target: data::target(line),
            path: line.path(),
        },
        // предикаты лежат только в наборах данных, разбор их не пропускает
        other => unreachable!("условие {other}"),
    }
}

fn store(line: &mut Line) -> Store {
    match line.word() {
        "score" => Store::Score {
            targets: line.holder(),
            objective: line.text(),
        },
        "bossbar" => Store::Bar {
            id: line.text(),
            max: line.word() == "max",
        },
        other => {
            let target = match other {
                "block" => Target::Block(line.coords()),
                "entity" => Target::Entity(line.selector()),
                _ => Target::Storage(line.text()),
            };
            let path = line.path();
            let kind = match line.word() {
                "byte" => Number::Byte,
                "short" => Number::Short,
                "int" => Number::Int,
                "long" => Number::Long,
                "float" => Number::Float,
                _ => Number::Double,
            };
            Store::Data {
                target,
                path,
                kind,
                scale: line.double(),
            }
        }
    }
}

fn relation(word: &str) -> Relation {
    match word {
        "owner" => Relation::Owner,
        "leasher" => Relation::Leasher,
        "target" => Relation::Target,
        "attacker" => Relation::Attacker,
        "vehicle" => Relation::Vehicle,
        "controller" => Relation::Controller,
        "origin" => Relation::Origin,
        _ => Relation::Passengers,
    }
}

fn eyes(line: &mut Line) -> bool {
    match line.value() {
        &Value::Anchor(eyes) => eyes,
        _ => unreachable!("якорь есть в дереве"),
    }
}

pub(super) fn build(tree: &Tree, steps: &[Step]) -> Chain {
    let mut line = Line::new(steps, 1);
    let mut stages = Vec::new();
    let tail = loop {
        let stage = match line.word() {
            "run" => break Tail::Run(Box::new(super::build(tree, line.rest()))),
            word @ ("if" | "unless") => {
                let expected = word == "if";
                let condition = condition(&mut line);
                if line.done() {
                    break Tail::Check {
                        expected,
                        condition,
                    };
                }
                Stage::Test {
                    expected,
                    condition,
                }
            }
            "as" => Stage::As(line.selector()),
            "at" => Stage::At(line.selector()),
            "store" => Stage::Store {
                result: line.word() == "result",
                sink: store(&mut line),
            },
            "positioned" => match line.peek() {
                "as" => {
                    line.word();
                    Stage::PositionedAs(line.selector())
                }
                "over" => {
                    line.word();
                    match line.value() {
                        &Value::Heightmap(map) => Stage::PositionedOver(map),
                        _ => unreachable!("карта высот есть в дереве"),
                    }
                }
                _ => Stage::Positioned(line.coords()),
            },
            "rotated" => match line.peek() {
                "as" => {
                    line.word();
                    Stage::RotatedAs(line.selector())
                }
                _ => match line.value() {
                    &Value::Rotation(yaw, pitch) => Stage::Rotated(yaw, pitch),
                    _ => unreachable!("поворот есть в дереве"),
                },
            },
            "facing" => match line.peek() {
                "entity" => {
                    line.word();
                    Stage::FacingEntity(line.selector(), eyes(&mut line))
                }
                _ => Stage::Facing(line.coords()),
            },
            "align" => match line.value() {
                &Value::Swizzle(axes) => Stage::Align(axes),
                _ => unreachable!("оси есть в дереве"),
            },
            "anchored" => Stage::Anchored(eyes(&mut line)),
            "in" => Stage::In(line.text()),
            "summon" => Stage::Summon(line.text()),
            "on" => Stage::On(relation(line.word())),
            other => unreachable!("подкоманда {other}"),
        };
        stages.push(stage);
    };
    Chain { stages, tail }
}
