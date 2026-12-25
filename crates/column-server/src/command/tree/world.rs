//! Ветки дерева для команд над миром: `forceload`, `tick`, `worldborder`.

use super::{ADMINS, GAMEMASTERS, Kind, Spec, argument, literal};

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
