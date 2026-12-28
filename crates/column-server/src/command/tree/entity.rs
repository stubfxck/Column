//! Ветки дерева для команд над существами.

use super::{
    ENTITIES, ENTITY, GAMEMASTERS, Kind, PLAYER, PLAYERS, Spec, argument, literal, resource,
};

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

pub(super) fn item() -> Spec {
    let slot = |name| argument(name, Kind::ItemSlot);
    let modifier = || argument("modifier", Kind::LootModifier).runs();
    // ветки `with` и `from` одинаковы у блока и у существ
    let fill = |target: Spec| {
        let count = argument("count", Kind::Int { min: 1, max: 99 }).runs();
        let item = argument("item", Kind::ItemStack).runs().then(count);
        let from = |name, what: Spec| {
            let source = slot("sourceSlot").runs().then(modifier());
            literal(name).then(what.then(source))
        };
        let from = literal("from")
            .then(from("block", argument("source", Kind::BlockPos)))
            .then(from("entity", argument("source", ENTITY)));
        target.then(literal("with").then(item)).then(from)
    };
    let block = argument("pos", Kind::BlockPos).then(fill(slot("slot")));
    let entity = argument("targets", ENTITIES).then(fill(slot("slot")));
    let replace = literal("replace")
        .then(literal("block").then(block))
        .then(literal("entity").then(entity));
    let change = || slot("slot").then(modifier());
    let block = literal("block").then(argument("pos", Kind::BlockPos).then(change()));
    let entity = literal("entity").then(argument("targets", ENTITIES).then(change()));
    literal("item")
        .requires(GAMEMASTERS)
        .then(replace)
        .then(literal("modify").then(block).then(entity))
}

/// Откуда `/loot` берет добычу: эти ветки висят под каждым местом назначения.
fn loot_sources(target: Spec) -> Spec {
    let held = |pos: Spec| {
        let tool = argument("tool", Kind::ItemStack).runs();
        pos.then(tool)
            .then(literal("mainhand").runs())
            .then(literal("offhand").runs())
    };
    let pos = || argument("pos", Kind::BlockPos).runs();
    let table = || argument("loot_table", Kind::LootTable);
    target
        .then(literal("fish").then(table().then(held(pos()))))
        .then(literal("loot").then(table().runs()))
        .then(literal("kill").then(argument("target", ENTITY).runs()))
        .then(literal("mine").then(held(pos())))
}

pub(super) fn loot() -> Spec {
    let count = || argument("count", Kind::Int { min: 0, max: i32::MAX });
    let slot = || loot_sources(argument("slot", Kind::ItemSlot)).then(loot_sources(count()));
    let entity = argument("entities", ENTITIES).then(slot());
    let block = argument("targetPos", Kind::BlockPos).then(slot());
    let replace = literal("replace")
        .then(literal("entity").then(entity))
        .then(literal("block").then(block));
    let insert = loot_sources(argument("targetPos", Kind::BlockPos));
    let give = loot_sources(argument("players", PLAYERS));
    let spawn = loot_sources(argument("targetPos", Kind::Vec3));
    literal("loot")
        .requires(GAMEMASTERS)
        .then(replace)
        .then(literal("insert").then(insert))
        .then(literal("give").then(give))
        .then(literal("spawn").then(spawn))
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
