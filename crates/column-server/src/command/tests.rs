use column_protocol::text::{Content, Text};
use column_worldgen::data::DataDir;
use column_worldgen::features::level::BlockData;

use super::args::Context;
use super::selector::{Range, Sort, TypeFilter};
use super::tree::{Step, Tree, Value};
use super::{Command, Coord, Coords, ParseError, Selector, Teleport, TimeAction, parse};
use crate::registries::Registries;

fn run(input: &str, level: u8) -> Option<Result<Command, (String, usize)>> {
    let data = BlockData::load(&DataDir::vanilla()?).unwrap();
    let resources = |_: &str, name: &str| {
        [
            "minecraft:overworld",
            "minecraft:the_end",
            "minecraft:day",
            "minecraft:player",
            "minecraft:zombie",
            "minecraft:plains",
            "minecraft:desert",
        ]
        .contains(&name)
    };
    let context = Context {
        data: &data,
        selectors: level >= 2,
        resources: &resources,
    };
    let parsed = parse(&Tree::new(), input, level, &context);
    Some(parsed.map_err(|e| {
        let key = match e.message {
            Text {
                content: Content::Translate(key, _),
                ..
            } => key,
            other => format!("{other:?}"),
        };
        (key, e.cursor)
    }))
}

fn absolute(value: f64) -> Coord {
    Coord {
        value,
        relative: false,
    }
}

#[test]
fn builds_commands_from_the_tree() {
    let Some(parsed) = run("tp Steve 10 64 -3", 2) else {
        return;
    };
    let expected = Teleport::ToPos {
        targets: Some(Selector::Name("Steve".into())),
        location: Coords::World([absolute(10.5), absolute(64.0), absolute(-2.5)]),
        rotation: None,
        facing: None,
    };
    assert_eq!(parsed, Ok(Command::Teleport(expected)));

    // одно имя это цель, а не список телепортируемых
    let to = Teleport::ToEntity {
        targets: None,
        destination: Selector::Name("Alex".into()),
    };
    assert_eq!(run("tp Alex", 2), Some(Ok(Command::Teleport(to))));

    let add = Command::Time {
        clock: Some(1),
        action: TimeAction::Add(24_000),
    };
    assert_eq!(run("time of the_end add 1d", 2), Some(Ok(add)));
}

#[test]
fn reports_errors_like_brigadier() {
    let Some(unknown) = run("tp 1 2 3", 0) else {
        return;
    };
    assert_eq!(unknown, Err(("command.unknown.command".into(), 0)));
    let error = |input| run(input, 4).unwrap().unwrap_err();
    assert_eq!(error("time"), ("command.unknown.command".into(), 4));
    assert_eq!(error("time set "), ("command.unknown.argument".into(), 8));
    assert_eq!(
        error("weather snow"),
        ("command.unknown.argument".into(), 8)
    );
    assert_eq!(error("seed 1"), ("command.unknown.argument".into(), 5));
}

/// Записи реестров ванили, на которые ссылаются доводы `resource`.
fn resources(registry: &str, name: &str) -> bool {
    let known: &[&str] = match registry {
        "minecraft:world_clock" => &["overworld", "the_end"],
        "minecraft:timeline" => &["day", "early_game", "moon", "villager_schedule"],
        "minecraft:mob_effect" => &["speed", "poison", "instant_health", "instant_damage"],
        "minecraft:entity_type" => &["cow", "zombie", "tnt", "player"],
        "minecraft:damage_type" => &["fall", "generic", "player_attack", "in_fire"],
        "minecraft:enchantment" => &["sharpness", "flame", "mending"],
        "minecraft:worldgen/biome" => &["plains", "desert"],
        _ => &[],
    };
    name.strip_prefix("minecraft:")
        .is_some_and(|n| known.contains(&n))
}

/// Значение довода так, как его пишет эталон.
fn value(data: &BlockData, step: &Step) -> Option<String> {
    let origin = [0.0; 3];
    Some(match step.value.as_ref()? {
        Value::Coords(coords) => {
            let at = coords.resolve(origin, (0.0, 0.0));
            if ["pos", "from", "to"].contains(&step.name) {
                let [x, y, z] = at.map(|v| v.floor() as i32);
                format!("{x} {y} {z}")
            } else {
                let [x, y, z] = at;
                format!("{x:.4} {y:.4} {z:.4}")
            }
        }
        Value::Rotation(yaw, pitch) => {
            format!("{:.4} {:.4}", yaw.value as f32, pitch.value as f32)
        }
        Value::Int(v) => v.to_string(),
        Value::Bool(on) => on.to_string(),
        Value::Float(v) => format!("{v:.6}"),
        Value::Double(v) => format!("{v:.6}"),
        Value::Range(min, max) => {
            let end = |v: &Option<i32>| v.map_or_else(String::new, |v| v.to_string());
            format!("{}..{}", end(min), end(max))
        }
        Value::Text(t) => t.clone(),
        Value::Anchor(eyes) => if *eyes { "eyes" } else { "feet" }.to_string(),
        Value::GameMode(mode) => crate::game::survival::MODES[usize::from(*mode)].to_string(),
        Value::Block(block) => data.reg.format_state(block.state),
        Value::Item(item) => item.name.clone(),
        Value::Nbt(_) => "*".into(),
        Value::Selector(_)
        | Value::Message(_)
        | Value::Filter(_)
        | Value::ItemFilter(_)
        | Value::Holder(_)
        | Value::Criteria(_)
        | Value::Operation(_)
        | Value::Slot(_)
        | Value::Color(_)
        | Value::Path(_)
        | Value::Swizzle(_)
        | Value::Heightmap(_)
        | Value::Slots(_)
        | Value::Particle(_)
        | Value::Seconds(..)
        | Value::Function(_) => "*".to_string(),
    })
}

fn failure(level: u8, input: &str, error: &ParseError) -> String {
    let Content::Translate(key, args) = &error.message.content else {
        return format!("parse\t{level}\t{input}\tother\t{:?}", error.message);
    };
    let args: Vec<&str> = args
        .iter()
        .map(|a| match &a.content {
            Content::Literal(text) => text.as_str(),
            Content::Translate(key, _) => key.as_str(),
            Content::Raw(_) => "",
        })
        .collect();
    // текст внутри этой ошибки у ванили собран кодеком Java, сверяются только ключ и место
    let args = if key == "argument.component.invalid" || key == "argument.style.invalid" {
        Vec::new()
    } else {
        args
    };
    // ваниль у слишком длинного сообщения не называет место
    let cursor = match error.cursor {
        super::NOWHERE => -1,
        at => at as i64,
    };
    format!(
        "parse\t{level}\t{input}\terror\t{key}\t{cursor}\t{}",
        args.join("|")
    )
}

/// Порядок правил у `/gamerule` в ванили берется из таблицы по хешам объектов и ничего не значит,
/// поэтому строки с ними сравниваются без учета порядка.
fn settle<S: AsRef<str>>(lines: &[S]) -> Vec<String> {
    const LIST: &str = "gamerule (";
    let mut lines: Vec<String> = lines
        .iter()
        .map(|line| {
            let line = line.as_ref();
            let Some(start) = line.find(LIST).map(|at| at + LIST.len()) else {
                return line.to_string();
            };
            let end = start + line[start..].find(')').expect("перечень закрыт");
            let mut names: Vec<&str> = line[start..end].split('|').collect();
            names.sort_unstable();
            format!("{}{}{}", &line[..start], names.join("|"), &line[end..])
        })
        .collect();
    let mut from = 0;
    while from < lines.len() {
        let rules = |line: &&String| line.contains("\tgamerule ");
        let run = lines[from..].iter().take_while(rules).count();
        lines[from..from + run].sort();
        from += run.max(1);
    }
    lines
}

#[test]
fn matches_the_vanilla_dispatcher() {
    let golden = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/commands.txt");
    let (Some(data), Ok(golden)) = (DataDir::vanilla(), std::fs::read_to_string(golden)) else {
        return;
    };
    let registries = Registries::load(&data).unwrap();
    let data = BlockData::load(&data).unwrap();
    let tree = Tree::new();
    let resources = |registry: &str, name: &str| {
        // у оракула теги биомов не привязаны и принимается любой; настоящие проверяет тест сервера
        if registry == "#minecraft:worldgen/biome"
            || registry == "#minecraft:point_of_interest_type"
        {
            return true;
        }
        // таблицы добычи оракул тоже не загружает и принимает любые
        if registry == "minecraft:loot_table" {
            return true;
        }
        if let Some(registry) = registry.strip_prefix('#') {
            let registry = registry.trim_start_matches("minecraft:");
            return registries.tag(registry, name).is_some();
        }
        match registry {
            "item" => registries.id("item", name).is_ok(),
            "minecraft:block"
            | "minecraft:item"
            | "minecraft:custom_stat"
            | "minecraft:attribute"
            | "minecraft:particle_type"
            | "minecraft:point_of_interest_type" => {
                let registry = registry.trim_start_matches("minecraft:");
                registries.id(registry, name).is_ok()
            }
            _ => resources(registry, name),
        }
    };
    let context = |level: u8| Context {
        data: &data,
        selectors: level >= 2,
        resources: &resources,
    };
    let lines: Vec<&str> = golden.lines().collect();

    for level in 0..5u8 {
        let prefix = format!("tree\t{level}\t");
        let expected: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|l| l.starts_with(&prefix))
            .collect();
        let got = settle(&tree.dump(level));
        assert_eq!(got, settle(&expected), "дерево уровня {level}");

        let prefix = format!("help\t{level}\t");
        let expected: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.strip_prefix(&prefix))
            .collect();
        let mut asked: Vec<&str> = Vec::new();
        for line in &expected {
            let command = line.split('\t').next().unwrap_or("-");
            if command != "-" && !asked.contains(&command) {
                asked.push(command);
            }
        }
        let mut got: Vec<String> = tree
            .usage(level)
            .into_iter()
            .map(|line| format!("-\t{line}"))
            .collect();
        for command in asked {
            match tree.help(command, level, &context(level)) {
                Some(found) => got.extend(found.iter().map(|l| format!("{command}\t{l}"))),
                None => got.push(format!("{command}\t?")),
            }
        }
        assert_eq!(settle(&got), settle(&expected), "help уровня {level}");
    }

    let mut wrong = Vec::new();
    let mut total = 0;
    for line in lines.iter().filter(|l| l.starts_with("parse\t")) {
        total += 1;
        let mut fields = line.split('\t').skip(1);
        let level: u8 = fields.next().unwrap().parse().unwrap();
        let input = fields.next().unwrap();
        let got = match tree.parse(input, level, &context(level)) {
            Ok(path) => {
                let nodes: Vec<&str> = path.iter().map(|s| s.name).collect();
                let values: Vec<String> = path.iter().filter_map(|s| value(&data, s)).collect();
                format!(
                    "parse\t{level}\t{input}\tok\t{}\t{}",
                    nodes.join(" "),
                    values.join("|")
                )
            }
            Err(error) => failure(level, input, &error),
        };
        if got != *line {
            wrong.push(format!("ваниль  {line}\nсервер  {got}"));
        }
    }
    let shown: Vec<&str> = wrong.iter().take(12).map(String::as_str).collect();
    assert!(
        wrong.is_empty(),
        "расходятся {} из {total}:\n{}",
        wrong.len(),
        shown.join("\n")
    );
}

/// Настройки селектора: что получилось и какой отказ приходит на ошибочные.
#[test]
fn selector_options() {
    if DataDir::vanilla().is_none() {
        return;
    }
    let query = |input: &str| match run(input, 4) {
        Some(Ok(Command::Kill(Some(Selector::Query(query))))) => *query,
        other => panic!("{input}: {other:?}"),
    };
    let found = query("kill @e[type=!minecraft:zombie, distance=..5.5,limit=3 ,sort=furthest]");
    assert_eq!(found.base, Selector::Entities);
    assert_eq!(
        found.distance,
        Some(Range {
            min: None,
            max: Some(5.5)
        })
    );
    assert_eq!((found.limit, found.sort), (Some(3), Some(Sort::Furthest)));
    let zombie = TypeFilter::Other("minecraft:zombie".into());
    assert_eq!(found.types, vec![(zombie, true)]);
    let found = query("kill @a[name=!\"Alex\",gamemode=!creative,level=2..,x=1,dz=-3]");
    assert_eq!(found.names, vec![("Alex".to_string(), true)]);
    assert_eq!(found.modes, vec![(1, true)]);
    assert_eq!(
        found.level,
        Some(Range {
            min: Some(2),
            max: None
        })
    );
    assert_eq!(
        (found.origin, found.size),
        ([Some(1.0), None, None], [None, None, Some(-3.0)])
    );

    let key = |input: &str| match run(input, 4) {
        Some(Err((key, _))) => key,
        other => panic!("{input}: {other:?}"),
    };
    for (input, expected) in [
        ("kill @a[limit=0]", "argument.entity.options.limit.toosmall"),
        ("kill @s[limit=1]", "argument.entity.options.inapplicable"),
        (
            "kill @a[type=zombie]",
            "argument.entity.options.inapplicable",
        ),
        (
            "kill @e[name=a,name=b]",
            "argument.entity.options.inapplicable",
        ),
        (
            "kill @e[distance=-1]",
            "argument.entity.options.distance.negative",
        ),
        ("kill @e[distance=5..1]", "argument.range.swapped"),
        ("kill @e[distance=]", "argument.range.empty"),
        (
            "kill @e[sort=best]",
            "argument.entity.options.sort.irreversible",
        ),
        (
            "kill @e[gamemode=hard]",
            "argument.entity.options.mode.invalid",
        ),
        (
            "kill @e[type=minecraft:nothing]",
            "argument.entity.options.type.invalid",
        ),
        ("kill @e[colour=red]", "argument.entity.options.unknown"),
        ("kill @e[limit]", "argument.entity.options.valueless"),
        ("kill @e[limit=1", "argument.entity.options.unterminated"),
    ] {
        assert_eq!(key(input), expected, "{input}");
    }
}
