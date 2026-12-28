//! Ветки дерева `/execute`: почти все подкоманды возвращают разбор к самой `execute`.

use super::data::providers;
use super::{ENTITIES, GAMEMASTERS, Kind, Spec, argument, literal, resource};

const HOLDER: Kind = Kind::ScoreHolder { multiple: false };
const HOLDERS: Kind = Kind::ScoreHolder { multiple: true };

/// Дальше идет следующая подкоманда.
fn back(node: Spec) -> Spec {
    node.redirect("execute")
}

/// Конец условия: им можно и закончить команду, и продолжить цепочку.
fn condition(node: Spec) -> Spec {
    back(node.runs())
}

fn blocks() -> Spec {
    let destination = argument("destination", Kind::BlockPos)
        .then(condition(literal("all")))
        .then(condition(literal("masked")));
    let end = argument("end", Kind::BlockPos).then(destination);
    literal("blocks").then(argument("start", Kind::BlockPos).then(end))
}

fn score() -> Spec {
    let mut objective = argument("targetObjective", Kind::Objective);
    for op in ["=", "<", "<=", ">", ">="] {
        let source = condition(argument("sourceObjective", Kind::Objective));
        objective = objective.then(literal(op).then(argument("source", HOLDER).then(source)));
    }
    let range = condition(argument("range", Kind::IntRange));
    objective = objective.then(literal("matches").then(range));
    literal("score").then(argument("target", HOLDER).then(objective))
}

fn items() -> Spec {
    let tail = || {
        let predicate = condition(argument("item_predicate", Kind::ItemPredicate));
        argument("slots", Kind::Slots).then(predicate)
    };
    let entity = literal("entity").then(argument("entities", ENTITIES).then(tail()));
    let block = literal("block").then(argument("pos", Kind::BlockPos).then(tail()));
    literal("items").then(entity).then(block)
}

fn conditions(word: &'static str) -> Spec {
    let pos = || argument("pos", Kind::BlockPos);
    let block = pos().then(condition(argument("block", Kind::BlockPredicate)));
    let biomes = Kind::ResourceOrTag {
        registry: "minecraft:worldgen/biome".into(),
    };
    let biome = pos().then(condition(argument("biome", biomes)));
    let dimension = condition(argument("dimension", Kind::Dimension));
    let entities = condition(argument("entities", ENTITIES));
    let predicate = condition(argument("predicate", Kind::LootPredicate));
    let function = back(argument("name", Kind::Function));
    let range = condition(argument("range", Kind::FloatRange));
    let mut data = literal("data");
    let found = |source: Spec| source.then(condition(argument("path", Kind::NbtPath)));
    for provider in providers("source", "sourcePos", found) {
        data = data.then(provider);
    }
    literal(word)
        .then(literal("block").then(block))
        .then(literal("biome").then(biome))
        .then(literal("loaded").then(condition(pos())))
        .then(literal("dimension").then(dimension))
        .then(score())
        .then(blocks())
        .then(literal("entity").then(entities))
        .then(literal("predicate").then(predicate))
        .then(literal("function").then(function))
        .then(items())
        .then(literal("stopwatch").then(argument("id", Kind::Location).then(range)))
        .then(data)
}

fn store(word: &'static str) -> Spec {
    let objective = back(argument("objective", Kind::Objective));
    let score = literal("score").then(argument("targets", HOLDERS).then(objective));
    let bar = argument("id", Kind::Location)
        .then(back(literal("value")))
        .then(back(literal("max")));
    let mut node = literal(word)
        .then(score)
        .then(literal("bossbar").then(bar));
    let written = |target: Spec| {
        let mut path = argument("path", Kind::NbtPath);
        for kind in ["int", "float", "short", "long", "double", "byte"] {
            let scale = Kind::Double {
                min: -f64::MAX,
                max: f64::MAX,
            };
            path = path.then(literal(kind).then(back(argument("scale", scale))));
        }
        target.then(path)
    };
    for provider in providers("target", "targetPos", written) {
        node = node.then(provider);
    }
    node
}

fn on() -> Spec {
    let mut node = literal("on");
    for relation in [
        "owner",
        "leasher",
        "target",
        "attacker",
        "vehicle",
        "controller",
        "origin",
        "passengers",
    ] {
        node = node.then(back(literal(relation)));
    }
    node
}

pub(super) fn execute() -> Spec {
    let targets = || argument("targets", ENTITIES);
    let anchor = || argument("anchor", Kind::Anchor);
    let positioned = literal("positioned")
        .then(back(argument("pos", Kind::Vec3)))
        .then(literal("as").then(back(targets())))
        .then(literal("over").then(back(argument("heightmap", Kind::Heightmap))));
    let rotated = literal("rotated")
        .then(back(argument("rot", Kind::Rotation)))
        .then(literal("as").then(back(targets())));
    let facing = literal("facing")
        .then(literal("entity").then(targets().then(back(anchor()))))
        .then(back(argument("pos", Kind::Vec3)));
    let summoned = argument("entity", resource("minecraft:entity_type"));
    literal("execute")
        .requires(GAMEMASTERS)
        .then(literal("run").redirect(""))
        .then(conditions("if"))
        .then(conditions("unless"))
        .then(literal("as").then(back(targets())))
        .then(literal("at").then(back(targets())))
        .then(literal("store").then(store("result")).then(store("success")))
        .then(positioned)
        .then(rotated)
        .then(facing)
        .then(literal("align").then(back(argument("axes", Kind::Swizzle))))
        .then(literal("anchored").then(back(anchor())))
        .then(literal("in").then(back(argument("dimension", Kind::Dimension))))
        .then(literal("summon").then(back(summoned)))
        .then(on())
}
