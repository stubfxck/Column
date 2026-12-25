//! Ветки дерева для табло, команд игроков и боссбаров.

use super::{EVERYONE, GAMEMASTERS, Kind, PLAYERS, Spec, argument, literal};
use crate::bossbar::{COLORS as BAR_COLORS, OVERLAYS};
use crate::scoreboard::{COLLISION, VISIBILITY};

const HOLDER: Kind = Kind::ScoreHolder { multiple: false };
const HOLDERS: Kind = Kind::ScoreHolder { multiple: true };

fn targets() -> Spec {
    argument("targets", HOLDERS)
}

fn objective() -> Spec {
    argument("objective", Kind::Objective)
}

fn component(name: &'static str) -> Spec {
    argument(name, Kind::Component)
}

/// `addNumberFormats`: сам узел снимает формат.
fn formats(top: Spec) -> Spec {
    top.runs()
        .then(literal("blank").runs())
        .then(literal("fixed").then(component("contents").runs()))
        .then(literal("styled").then(argument("style", Kind::Style).runs()))
}

fn int(name: &'static str, min: i32) -> Spec {
    let kind = Kind::Int { min, max: i32::MAX };
    argument(name, kind)
}

fn objectives() -> Spec {
    let add = argument("objective", Kind::Word).then(
        argument("criteria", Kind::Criteria)
            .runs()
            .then(component("displayName").runs()),
    );
    let modify = objective()
        .then(literal("displayname").then(component("displayName").runs()))
        .then(
            literal("rendertype")
                .then(literal("integer").runs())
                .then(literal("hearts").runs()),
        )
        .then(literal("displayautoupdate").then(argument("value", Kind::Bool).runs()))
        .then(formats(literal("numberformat")));
    let slot = argument("slot", Kind::Slot)
        .runs()
        .then(objective().runs());
    literal("objectives")
        .then(literal("list").runs())
        .then(literal("add").then(add))
        .then(literal("modify").then(modify))
        .then(literal("remove").then(objective().runs()))
        .then(literal("setdisplay").then(slot))
}

fn players() -> Spec {
    let change = |name, min| {
        literal(name).then(targets().then(objective().then(int("score", min).runs())))
    };
    let name = literal("name").then(
        targets().then(objective().runs().then(component("name").runs())),
    );
    let format = literal("numberformat").then(targets().then(formats(objective())));
    let operation = targets().then(argument("targetObjective", Kind::Objective).then(
        argument("operation", Kind::Operation).then(
            argument("source", HOLDERS)
                .then(argument("sourceObjective", Kind::Objective).runs()),
        ),
    ));
    literal("players")
        .then(
            literal("list")
                .runs()
                .then(argument("target", HOLDER).runs()),
        )
        .then(change("set", i32::MIN))
        .then(literal("get").then(argument("target", HOLDER).then(objective().runs())))
        .then(change("add", 0))
        .then(change("remove", 0))
        .then(literal("reset").then(targets().runs().then(objective().runs())))
        .then(literal("enable").then(targets().then(objective().runs())))
        .then(literal("display").then(name).then(format))
        .then(literal("operation").then(operation))
}

pub(super) fn scoreboard() -> Spec {
    literal("scoreboard")
        .requires(GAMEMASTERS)
        .then(objectives())
        .then(players())
}

pub(super) fn team() -> Spec {
    let team = || argument("team", Kind::Team);
    let words = |name, values: [&'static str; 4]| {
        let mut spec = literal(name);
        // порядок веток у ванили: `always` стоит последним
        for value in values.into_iter().skip(1).chain(values.into_iter().take(1)) {
            spec = spec.then(literal(value).runs());
        }
        spec
    };
    let flag = |name| literal(name).then(argument("allowed", Kind::Bool).runs());
    let [always, never, push_others, push_own] = COLLISION;
    let collision = literal("collisionRule")
        .then(literal(never).runs())
        .then(literal(push_own).runs())
        .then(literal(push_others).runs())
        .then(literal(always).runs());
    let color = literal("color")
        .then(literal("reset").runs())
        .then(argument("value", Kind::TeamColor).runs());
    let modify = team()
        .then(literal("displayName").then(component("displayName").runs()))
        .then(color)
        .then(flag("friendlyFire"))
        .then(flag("seeFriendlyInvisibles"))
        .then(words("nametagVisibility", VISIBILITY))
        .then(words("deathMessageVisibility", VISIBILITY))
        .then(collision)
        .then(literal("prefix").then(component("prefix").runs()))
        .then(literal("suffix").then(component("suffix").runs()));
    let add = argument("team", Kind::Word)
        .runs()
        .then(component("displayName").runs());
    literal("team")
        .requires(GAMEMASTERS)
        .then(literal("list").runs().then(team().runs()))
        .then(literal("add").then(add))
        .then(literal("remove").then(team().runs()))
        .then(literal("empty").then(team().runs()))
        .then(literal("join").then(team().runs().then(argument("members", HOLDERS).runs())))
        .then(literal("leave").then(argument("members", HOLDERS).runs()))
        .then(literal("modify").then(modify))
}

pub(super) fn teammsg() -> Spec {
    literal("teammsg")
        .requires(EVERYONE)
        .then(argument("message", Kind::Message).runs())
}

pub(super) fn trigger() -> Spec {
    let value = |name| literal(name).then(int("value", i32::MIN).runs());
    literal("trigger").then(objective().runs().then(value("add")).then(value("set")))
}

pub(super) fn bossbar() -> Spec {
    let id = || argument("id", Kind::Location);
    let mut color = literal("color");
    for name in BAR_COLORS {
        color = color.then(literal(name).runs());
    }
    let mut style = literal("style");
    for name in OVERLAYS {
        style = style.then(literal(name).runs());
    }
    let players = literal("players")
        .runs()
        .then(argument("targets", PLAYERS).runs());
    let set = id()
        .then(literal("name").then(component("name").runs()))
        .then(color)
        .then(style)
        .then(literal("value").then(int("value", 0).runs()))
        .then(literal("max").then(int("max", 1).runs()))
        .then(literal("visible").then(argument("visible", Kind::Bool).runs()))
        .then(players);
    let mut get = id();
    for name in ["value", "max", "visible", "players"] {
        get = get.then(literal(name).runs());
    }
    literal("bossbar")
        .requires(GAMEMASTERS)
        .then(literal("add").then(id().then(component("name").runs())))
        .then(literal("remove").then(id().runs()))
        .then(literal("list").runs())
        .then(literal("set").then(set))
        .then(literal("get").then(get))
}
