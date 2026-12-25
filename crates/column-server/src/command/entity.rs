//! Команды над существами: `damage`, `enchant`, `swing`, `rotate`, `spectate`.

use super::tree::Step;
use super::{Command, Coord, Coords, Selector};
use super::{coords, find, has, number, rotation, selector, text};
use crate::command::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum EntityCommand {
    Damage {
        target: Selector,
        amount: f32,
        kind: Option<String>,
        /// Откуда удар, когда обидчика нет.
        at: Option<Coords>,
        /// Чем ударили.
        by: Option<Selector>,
        /// Кто за этим стоит.
        from: Option<Selector>,
    },
    Enchant(Selector, String, i32),
    /// Без целей машет вызвавший; `true` у левой руки.
    Swing(Option<Selector>, bool),
    Rotate(Selector, Turn),
    /// За кем следить и кому; без первого слежка кончается.
    Spectate(Option<Selector>, Option<Selector>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Turn {
    /// `yaw pitch`.
    To(Coord, Coord),
    Point(Coords),
    /// Ноги или глаза сущности.
    Entity {
        target: Selector,
        eyes: bool,
    },
}

pub(super) fn build(name: &str, path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    let named = |name| selector(path, name);
    Command::Entity(match name {
        "damage" => EntityCommand::Damage {
            target: named("target").expect(ARGUMENT),
            amount: match find(path, "amount") {
                Some(&Value::Float(v)) => v,
                _ => unreachable!("{ARGUMENT}"),
            },
            kind: text(path, "damageType"),
            at: coords(path, "location"),
            by: named("entity"),
            from: named("cause"),
        },
        "enchant" => EntityCommand::Enchant(
            named("targets").expect(ARGUMENT),
            text(path, "enchantment").expect(ARGUMENT),
            number(path, "level").unwrap_or(1),
        ),
        "swing" => EntityCommand::Swing(named("targets"), has(path, "offhand")),
        "rotate" => {
            let turn = if let Some((yaw, pitch)) = rotation(path) {
                Turn::To(yaw, pitch)
            } else if let Some(target) = named("facingEntity") {
                let eyes = matches!(find(path, "facingAnchor"), Some(Value::Anchor(true)));
                Turn::Entity { target, eyes }
            } else {
                Turn::Point(coords(path, "facingLocation").expect(ARGUMENT))
            };
            EntityCommand::Rotate(named("target").expect(ARGUMENT), turn)
        }
        "spectate" => EntityCommand::Spectate(named("target"), named("player")),
        _ => unreachable!("команда {name} есть в дереве"),
    })
}
