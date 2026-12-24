//! Лопата, мотыга, топор и соты по блокам (`useOn` этих предметов): что стало с блоком, что
//! прозвучало и что выпало.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::BlockData;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Shovel,
    Hoe,
    Axe,
    Honeycomb,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tooled {
    pub state: StateId,
    /// Звук для всех вокруг, кроме применившего: свой клиент играет сам.
    pub sound: Option<&'static str>,
    /// Событие мира и слышит ли его сам применивший.
    pub event: Option<(i32, bool)>,
    /// Предмет, выпадающий с грани блока.
    pub drop: Option<&'static str>,
}

impl Tooled {
    fn new(state: StateId, sound: &'static str) -> Self {
        Self {
            state,
            sound: Some(sound),
            event: None,
            drop: None,
        }
    }
}

/// `face_down`: щелчок по нижней грани; `air_above`: над блоком воздух.
pub fn use_tool(
    data: &BlockData,
    tool: Tool,
    state: StateId,
    face_down: bool,
    air_above: bool,
) -> Option<Tooled> {
    let name = data.reg.name(state);
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    match tool {
        Tool::Shovel if !face_down => shovel(data, state, name, air_above),
        Tool::Shovel => None,
        Tool::Hoe => hoe(data, name, !face_down && air_above),
        Tool::Axe => axe(data, state, name),
        Tool::Honeycomb => {
            let waxed = block(data, &format!("waxed_{name}"))?;
            Some(Tooled {
                state: data.reg.with_properties_of(waxed, state),
                sound: None,
                event: Some((3003, false)),
                drop: None,
            })
        }
    }
}

fn block(data: &BlockData, name: &str) -> Option<u32> {
    data.reg.block_index(&format!("minecraft:{name}"))
}

fn plain(data: &BlockData, name: &str) -> Option<StateId> {
    data.reg.default_state(&format!("minecraft:{name}"))
}

/// Тропинка из земли с воздухом над ней; горящий костер гаснет.
fn shovel(data: &BlockData, state: StateId, name: &str, air_above: bool) -> Option<Tooled> {
    let flat = matches!(
        name,
        "grass_block" | "dirt" | "podzol" | "coarse_dirt" | "mycelium" | "rooted_dirt"
    );
    if flat && air_above {
        let path = plain(data, "dirt_path")?;
        return Some(Tooled::new(path, "item.shovel.flatten"));
    }
    let lit = matches!(name, "campfire" | "soul_campfire")
        && data.reg.property(state, "lit") == Some("true");
    if !lit {
        return None;
    }
    Some(Tooled {
        state: data.reg.with_property(state, "lit", "false")?,
        sound: None,
        event: Some((1009, true)),
        drop: None,
    })
}

/// Грядка из дерна и земли; корнистая земля отдает корни с любой стороны.
fn hoe(data: &BlockData, name: &str, open: bool) -> Option<Tooled> {
    let (next, needs_open, drop) = match name {
        "grass_block" | "dirt_path" | "dirt" => ("farmland", true, None),
        "coarse_dirt" => ("dirt", true, None),
        "rooted_dirt" => ("dirt", false, Some("minecraft:hanging_roots")),
        _ => return None,
    };
    if needs_open && !open {
        return None;
    }
    Some(Tooled {
        drop,
        ..Tooled::new(plain(data, next)?, "item.hoe.till")
    })
}

/// Обтесывает бревна, соскабливает окисел и воск с меди.
fn axe(data: &BlockData, state: StateId, name: &str) -> Option<Tooled> {
    let turned = |to: u32| data.reg.with_properties_of(to, state);
    let woody = name == "bamboo_block"
        || ["_log", "_wood", "_stem", "_hyphae"]
            .iter()
            .any(|end| name.ends_with(end));
    if woody && let Some(stripped) = block(data, &format!("stripped_{name}")) {
        return Some(Tooled::new(turned(stripped), "item.axe.strip"));
    }
    let (found, sound, event) = if let Some(cleaner) = scraped(name).and_then(|n| block(data, &n)) {
        (cleaner, "item.axe.scrape", 3005)
    } else {
        let bare = block(data, name.strip_prefix("waxed_")?)?;
        (bare, "item.axe.wax_off", 3004)
    };
    Some(Tooled {
        event: Some((event, false)),
        ..Tooled::new(turned(found), sound)
    })
}

/// Медь на ступень менее окисленная.
pub(super) fn scraped(name: &str) -> Option<String> {
    let steps = [
        ("exposed_", ""),
        ("weathered_", "exposed_"),
        ("oxidized_", "weathered_"),
    ];
    let (rest, back) = steps
        .iter()
        .find_map(|&(from, back)| Some((name.strip_prefix(from)?, back)))?;
    let cleaner = format!("{back}{rest}");
    // сам медный блок без окисла называется иначе
    Some(if cleaner == "copper" {
        "copper_block".into()
    } else {
        cleaner
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use column_worldgen::data::DataDir;

    /// Каждое состояние каждым инструментом сверяется с `tool_uses.txt`.
    #[test]
    fn tools_change_blocks_like_vanilla() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
        let dir = DataDir::new(root);
        if !std::path::Path::new(root).join("data").is_dir() {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        }
        let data = BlockData::load(&dir).unwrap();
        let tools = [
            ("iron_shovel", Tool::Shovel),
            ("iron_hoe", Tool::Hoe),
            ("iron_axe", Tool::Axe),
            ("honeycomb", Tool::Honeycomb),
        ];
        // отрезок состояний: сдвиг номера, под блоком, по нижней грани, звук, событие, выпавшее
        let mut want = std::collections::HashMap::new();
        for line in include_str!("../../tests/golden/tool_uses.txt").lines() {
            let f: Vec<&str> = line.split(' ').collect();
            let number = |i: usize| f[i].parse::<i32>().unwrap();
            for state in number(1)..number(1) + number(2) {
                let got = (
                    state + number(3),
                    f[4] == "1",
                    f[5] == "1",
                    f[6].to_string(),
                    number(7),
                    f[8].to_string(),
                );
                want.insert((f[0].to_string(), state), got);
            }
        }
        for (name, tool) in tools {
            for state in 0..data.reg.state_count() {
                let state = state as StateId;
                let got = use_tool(&data, tool, state, false, true).map(|done| {
                    let plain = |face_down, air_above| {
                        use_tool(&data, tool, state, face_down, air_above).is_some()
                    };
                    let drop = done
                        .drop
                        .map_or("-", |d| d.trim_start_matches("minecraft:"));
                    (
                        i32::from(done.state),
                        plain(false, false),
                        plain(true, true),
                        done.sound.unwrap_or("-").to_string(),
                        done.event.map_or(0, |e| e.0),
                        drop.to_string(),
                    )
                });
                let found = want.get(&(name.to_string(), i32::from(state)));
                let shown = data.reg.format_state(state);
                assert_eq!(got.as_ref(), found, "{name} по {shown}");
            }
        }
    }
}
