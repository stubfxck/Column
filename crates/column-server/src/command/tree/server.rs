//! Ветки дерева для служебных команд.

use super::{ADMINS, GAMEMASTERS, Kind, PLAYERS, Spec, argument, literal};

pub(super) fn version() -> Spec {
    literal("version").requires(GAMEMASTERS).runs()
}

pub(super) fn set_idle_timeout() -> Spec {
    let minutes = Kind::Int {
        min: 0,
        max: i32::MAX,
    };
    literal("setidletimeout")
        .requires(ADMINS)
        .then(argument("minutes", minutes).runs())
}

pub(super) fn transfer() -> Spec {
    let port = argument(
        "port",
        Kind::Int {
            min: 1,
            max: 65535,
        },
    )
    .runs()
    .then(argument("players", PLAYERS).runs());
    literal("transfer")
        .requires(ADMINS)
        .then(argument("hostname", Kind::Phrase).runs().then(port))
}

/// `seed [includeWorldSeed [includeSequenceId]]`.
fn salt() -> Spec {
    argument(
        "seed",
        Kind::Int {
            min: i32::MIN,
            max: i32::MAX,
        },
    )
    .runs()
    .then(
        argument("includeWorldSeed", Kind::Bool)
            .runs()
            .then(argument("includeSequenceId", Kind::Bool).runs()),
    )
}

pub(super) fn random() -> Spec {
    let draw = |name| {
        let sequence = argument("sequence", Kind::Location)
            .requires(GAMEMASTERS)
            .runs();
        literal(name).then(argument("range", Kind::IntRange).runs().then(sequence))
    };
    let reset = literal("reset")
        .requires(GAMEMASTERS)
        .then(literal("*").runs().then(salt()))
        .then(argument("sequence", Kind::Location).runs().then(salt()));
    literal("random")
        .then(draw("value"))
        .then(draw("roll"))
        .then(reset)
}

pub(super) fn stopwatch() -> Spec {
    let id = || argument("id", Kind::Location);
    let scale = argument(
        "scale",
        Kind::Double {
            min: -f64::MAX,
            max: f64::MAX,
        },
    )
    .runs();
    literal("stopwatch")
        .requires(GAMEMASTERS)
        .then(literal("create").then(id().runs()))
        .then(literal("query").then(id().then(scale).runs()))
        .then(literal("restart").then(id().runs()))
        .then(literal("remove").then(id().runs()))
}
