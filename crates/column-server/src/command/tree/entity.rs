//! Ветки дерева для команд над существами.

use super::{ENTITIES, ENTITY, GAMEMASTERS, Kind, PLAYER, Spec, argument, literal, resource};

pub(super) fn damage() -> Spec {
    let by = argument("entity", ENTITY)
        .runs()
        .then(literal("from").then(argument("cause", ENTITY).runs()));
    let damage_type = argument("damageType", resource("minecraft:damage_type"))
        .runs()
        .then(literal("at").then(argument("location", Kind::Vec3).runs()))
        .then(literal("by").then(by));
    let amount = argument(
        "amount",
        Kind::Float {
            min: 0.0,
            max: f32::MAX,
        },
    )
    .runs()
    .then(damage_type);
    literal("damage")
        .requires(GAMEMASTERS)
        .then(argument("target", ENTITY).then(amount))
}

pub(super) fn attribute() -> Spec {
    let double = || Kind::Double {
        min: -f64::MAX,
        max: f64::MAX,
    };
    let scale = || argument("scale", double()).runs();
    let get = || literal("get").runs().then(scale());
    let mut value = argument("value", double());
    for operation in ["add_value", "add_multiplied_base", "add_multiplied_total"] {
        value = value.then(literal(operation).runs());
    }
    let id = || argument("id", Kind::Location);
    let modifier = literal("modifier")
        .then(literal("add").then(id().then(value)))
        .then(literal("remove").then(id().runs()))
        .then(literal("value").then(literal("get").then(id().runs().then(scale()))));
    let base = literal("base")
        .then(literal("set").then(argument("value", double()).runs()))
        .then(get())
        .then(literal("reset").runs());
    let attribute = argument("attribute", resource("minecraft:attribute"))
        .then(get())
        .then(base)
        .then(modifier);
    literal("attribute")
        .requires(GAMEMASTERS)
        .then(argument("target", ENTITY).then(attribute))
}

pub(super) fn enchant() -> Spec {
    let level = argument(
        "level",
        Kind::Int {
            min: 0,
            max: i32::MAX,
        },
    )
    .runs();
    let enchantment = argument("enchantment", resource("minecraft:enchantment"))
        .runs()
        .then(level);
    literal("enchant")
        .requires(GAMEMASTERS)
        .then(argument("targets", ENTITIES).then(enchantment))
}

pub(super) fn swing() -> Spec {
    let targets = argument("targets", ENTITIES)
        .runs()
        .then(literal("mainhand").runs())
        .then(literal("offhand").runs());
    literal("swing")
        .requires(GAMEMASTERS)
        .runs()
        .then(targets)
}

pub(super) fn rotate() -> Spec {
    let entity = argument("facingEntity", ENTITY)
        .runs()
        .then(argument("facingAnchor", Kind::Anchor).runs());
    let facing = literal("facing")
        .then(literal("entity").then(entity))
        .then(argument("facingLocation", Kind::Vec3).runs());
    let target = argument("target", ENTITY)
        .then(argument("rotation", Kind::Rotation).runs())
        .then(facing);
    literal("rotate").requires(GAMEMASTERS).then(target)
}

pub(super) fn spectate() -> Spec {
    let target = argument("target", ENTITY)
        .runs()
        .then(argument("player", PLAYER).runs());
    literal("spectate")
        .requires(GAMEMASTERS)
        .runs()
        .then(target)
}
