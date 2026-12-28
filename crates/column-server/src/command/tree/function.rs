//! Ветки дерева `/function`, `/schedule`, `/return`, `/datapack` и `/reload`.

use super::data::providers;
use super::{GAMEMASTERS, Kind, OWNERS, Spec, argument, literal};

fn name(word: &'static str) -> Spec {
    argument(word, Kind::Function)
}

pub(super) fn function() -> Spec {
    let mut with = literal("with");
    for provider in providers("source", "sourcePos", |source| {
        source.runs().then(argument("path", Kind::NbtPath).runs())
    }) {
        with = with.then(provider);
    }
    let written = argument("arguments", Kind::Nbt).runs();
    literal("function")
        .requires(GAMEMASTERS)
        .then(name("name").runs().then(written).then(with))
}

pub(super) fn schedule() -> Spec {
    let time = argument("time", Kind::Time { min: 0 })
        .runs()
        .then(literal("append").runs())
        .then(literal("replace").runs());
    literal("schedule")
        .requires(GAMEMASTERS)
        .then(literal("function").then(name("function").then(time)))
        .then(literal("clear").then(argument("function", Kind::Greedy).runs()))
}

pub(super) fn back() -> Spec {
    let value = argument(
        "value",
        Kind::Int {
            min: i32::MIN,
            max: i32::MAX,
        },
    );
    literal("return")
        .requires(GAMEMASTERS)
        .then(value.runs())
        .then(literal("fail").runs())
        .then(literal("run").redirect(""))
}

pub(super) fn reload() -> Spec {
    literal("reload").requires(GAMEMASTERS).runs()
}

pub(super) fn datapack() -> Spec {
    let existing = || argument("existing", Kind::Phrase).runs();
    let enable = argument("name", Kind::Phrase)
        .runs()
        .then(literal("after").then(existing()))
        .then(literal("before").then(existing()))
        .then(literal("last").runs())
        .then(literal("first").runs());
    let list = literal("list")
        .runs()
        .then(literal("available").runs())
        .then(literal("enabled").runs());
    let create = literal("create").requires(OWNERS).then(
        argument("id", Kind::Phrase).then(argument("description", Kind::Component).runs()),
    );
    literal("datapack")
        .requires(GAMEMASTERS)
        .then(literal("enable").then(enable))
        .then(literal("disable").then(argument("name", Kind::Phrase).runs()))
        .then(list)
        .then(create)
}
