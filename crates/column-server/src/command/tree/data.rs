//! Ветки дерева `/data`.

use super::{ENTITY, GAMEMASTERS, Kind, Spec, argument, literal};

const ANY_DOUBLE: Kind = Kind::Double {
    min: -f64::MAX,
    max: f64::MAX,
};
const ANY_INT: Kind = Kind::Int {
    min: i32::MIN,
    max: i32::MAX,
};

/// `entity`, `block` и `storage` с доводом, за которым идет `rest`.
pub(super) fn providers(
    entity: &'static str,
    block: &'static str,
    rest: impl Fn(Spec) -> Spec,
) -> [Spec; 3] {
    [
        literal("entity").then(rest(argument(entity, ENTITY))),
        literal("block").then(rest(argument(block, Kind::BlockPos))),
        literal("storage").then(rest(argument(entity, Kind::Location))),
    ]
}

fn targets(word: &'static str, rest: impl Fn(Spec) -> Spec) -> Spec {
    let mut node = literal(word);
    for provider in providers("target", "targetPos", rest) {
        node = node.then(provider);
    }
    node
}

fn sources(word: &'static str, rest: impl Fn(Spec) -> Spec) -> Spec {
    let mut node = literal(word);
    for provider in providers("source", "sourcePos", rest) {
        node = node.then(provider);
    }
    node
}

fn path(name: &'static str) -> Spec {
    argument(name, Kind::NbtPath)
}

/// `from`, `string` и `value` после действия.
fn origins(node: Spec) -> Spec {
    let from = sources("from", |source| {
        source.runs().then(path("sourcePath").runs())
    });
    let string = sources("string", |source| {
        let end = argument("end", ANY_INT).runs();
        let start = argument("start", ANY_INT).runs().then(end);
        source.runs().then(path("sourcePath").runs().then(start))
    });
    let value = literal("value").then(argument("value", Kind::NbtTag).runs());
    node.then(from).then(string).then(value)
}

fn modify(target: Spec) -> Spec {
    let index = argument("index", ANY_INT);
    target.then(
        path("targetPath")
            .then(literal("insert").then(origins(index)))
            .then(origins(literal("prepend")))
            .then(origins(literal("append")))
            .then(origins(literal("set")))
            .then(origins(literal("merge"))),
    )
}

pub(super) fn data() -> Spec {
    let get = |target: Spec| {
        let scale = argument("scale", ANY_DOUBLE).runs();
        target.runs().then(path("path").runs().then(scale))
    };
    literal("data")
        .requires(GAMEMASTERS)
        .then(targets("merge", |target| {
            target.then(argument("nbt", Kind::Nbt).runs())
        }))
        .then(targets("get", get))
        .then(targets("remove", |target| target.then(path("path").runs())))
        .then(targets("modify", modify))
}
