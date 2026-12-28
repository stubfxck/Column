//! Ветки дерева для команд над миром: `clone`, `fillbiome`, `forceload`, `spreadplayers`,
//! `tick`, `worldborder`.

use super::{ADMINS, ENTITIES, GAMEMASTERS, Kind, Spec, argument, literal, resource};

/// Как переносить копию: `force`, `move`, `normal`.
fn clone_modes(node: Spec) -> Spec {
    node.runs()
        .then(literal("force").runs())
        .then(literal("move").runs())
        .then(literal("normal").runs())
}

/// Что копировать: все, кроме воздуха или по условию.
fn clone_filters(node: Spec) -> Spec {
    let filter = argument("filter", Kind::BlockPredicate);
    node.runs()
        .then(clone_modes(literal("replace")))
        .then(clone_modes(literal("masked")))
        .then(literal("filtered").then(clone_modes(filter)))
}

fn clone_area() -> Spec {
    let to = || {
        clone_filters(argument("destination", Kind::BlockPos))
            .then(clone_filters(literal("strict")))
    };
    let dimension = argument("targetDimension", Kind::Dimension).then(to());
    let end = argument("end", Kind::BlockPos)
        .then(to())
        .then(literal("to").then(dimension));
    argument("begin", Kind::BlockPos).then(end)
}

pub(super) fn clone_blocks() -> Spec {
    let dimension = argument("sourceDimension", Kind::Dimension).then(clone_area());
    literal("clone")
        .requires(GAMEMASTERS)
        .then(clone_area())
        .then(literal("from").then(dimension))
}

pub(super) fn fillbiome() -> Spec {
    let filter = Kind::ResourceOrTag {
        registry: "minecraft:worldgen/biome".into(),
    };
    let biome = argument("biome", resource("minecraft:worldgen/biome"))
        .runs()
        .then(literal("replace").then(argument("filter", filter).runs()));
    literal("fillbiome")
        .requires(GAMEMASTERS)
        .then(argument("from", Kind::BlockPos).then(argument("to", Kind::BlockPos).then(biome)))
}

pub(super) fn spreadplayers() -> Spec {
    let float = |name, min| {
        argument(
            name,
            Kind::Float {
                min,
                max: f32::MAX,
            },
        )
    };
    let targets = || {
        argument("respectTeams", Kind::Bool).then(argument("targets", ENTITIES).runs())
    };
    let height = argument(
        "maxHeight",
        Kind::Int {
            min: i32::MIN,
            max: i32::MAX,
        },
    );
    let range = float("maxRange", 1.0)
        .then(targets())
        .then(literal("under").then(height.then(targets())));
    literal("spreadplayers")
        .requires(GAMEMASTERS)
        .then(argument("center", Kind::Vec2).then(float("spreadDistance", 0.0).then(range)))
}

pub(super) fn forceload() -> Spec {
    let area = |name| {
        literal(name).then(
            argument("from", Kind::ColumnPos)
                .runs()
                .then(argument("to", Kind::ColumnPos).runs()),
        )
    };
    literal("forceload")
        .requires(GAMEMASTERS)
        .then(area("add"))
        .then(area("remove").then(literal("all").runs()))
        .then(
            literal("query")
                .runs()
                .then(argument("pos", Kind::ColumnPos).runs()),
        )
}

pub(super) fn tick() -> Spec {
    let time = || argument("time", Kind::Time { min: 1 }).runs();
    let rate = argument(
        "rate",
        Kind::Float {
            min: 1.0,
            max: 10000.0,
        },
    )
    .runs();
    literal("tick")
        .requires(ADMINS)
        .then(literal("query").runs())
        .then(literal("rate").then(rate))
        .then(
            literal("step")
                .runs()
                .then(literal("stop").runs())
                .then(time()),
        )
        .then(literal("sprint").then(literal("stop").runs()).then(time()))
        .then(literal("unfreeze").runs())
        .then(literal("freeze").runs())
}

pub(super) fn worldborder() -> Spec {
    // `WorldBorder.MAX_SIZE`
    let size = || {
        let limit = f64::from(5.999997e7_f32);
        argument(
            "distance",
            Kind::Double {
                min: -limit,
                max: limit,
            },
        )
        .runs()
        .then(argument("time", Kind::Time { min: 0 }).runs())
    };
    let some = |name| {
        let kind = Kind::Float {
            min: 0.0,
            max: f32::MAX,
        };
        argument(name, kind).runs()
    };
    let blocks = argument(
        "distance",
        Kind::Int {
            min: 0,
            max: i32::MAX,
        },
    )
    .runs();
    literal("worldborder")
        .requires(GAMEMASTERS)
        .then(literal("add").then(size()))
        .then(literal("set").then(size()))
        .then(literal("center").then(argument("pos", Kind::Vec2).runs()))
        .then(
            literal("damage")
                .then(literal("amount").then(some("damagePerBlock")))
                .then(literal("buffer").then(some("distance"))),
        )
        .then(literal("get").runs())
        .then(
            literal("warning")
                .then(literal("distance").then(blocks))
                .then(literal("time").then(argument("time", Kind::Time { min: 0 }).runs())),
        )
}

pub(super) fn locate() -> Spec {
    let either = |registry: &str| Kind::ResourceOrTag {
        registry: registry.into(),
    };
    let structure = Kind::ResourceOrTagKey {
        registry: "minecraft:worldgen/structure".into(),
    };
    literal("locate")
        .requires(GAMEMASTERS)
        .then(literal("structure").then(argument("structure", structure).runs()))
        .then(
            literal("biome")
                .then(argument("biome", either("minecraft:worldgen/biome")).runs()),
        )
        .then(
            literal("poi")
                .then(argument("poi", either("minecraft:point_of_interest_type")).runs()),
        )
}
