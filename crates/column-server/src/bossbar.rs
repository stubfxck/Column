//! Боссбары команды `/bossbar` (`CustomBossEvents`): общие для мира, видят их названные игроки.
//! Пакеты копятся вместе с адресатом, их рассылает тик сервера.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use crate::game::{uuid_of, uuid_tag};

/// `BossBarColor` по номерам.
pub const COLORS: [&str; 7] = [
    "pink", "blue", "red", "green", "yellow", "purple", "white",
];
/// Цвет текста названия для каждого цвета полосы.
const TEXT_COLORS: [&str; 7] = [
    "red",
    "blue",
    "dark_red",
    "green",
    "yellow",
    "dark_blue",
    "white",
];
/// `BossBarOverlay` по номерам.
pub const OVERLAYS: [&str; 5] = [
    "progress",
    "notched_6",
    "notched_10",
    "notched_12",
    "notched_20",
];
const WHITE: usize = 6;

#[derive(Debug, Clone)]
pub struct Bar {
    uuid: u128,
    pub name: Tag,
    pub color: usize,
    pub overlay: usize,
    pub value: i32,
    pub max: i32,
    pub visible: bool,
    /// Затемнять небо, играть музыку босса, густить туман: командой не ставятся.
    flags: u8,
    pub players: BTreeSet<u128>,
}

impl Bar {
    fn progress(&self) -> f32 {
        (self.value as f32 / self.max as f32).clamp(0.0, 1.0)
    }

    fn add_packet(&self) -> Vec<u8> {
        let (color, overlay) = (self.color as i32, self.overlay as i32);
        play::boss_bar(
            self.uuid,
            &self.name,
            self.progress(),
            color,
            overlay,
            self.flags,
        )
    }

    /// Название в скобках цвета полосы, в подсказке имя полосы.
    pub fn title(&self, id: &str) -> Text {
        let text = |v: &str| Tag::String(v.to_string());
        let hover = vec![
            ("action".to_string(), text("show_text")),
            ("value".to_string(), text(id)),
        ];
        let inner = Tag::Compound(vec![
            ("text".to_string(), text("")),
            ("extra".to_string(), Tag::List(vec![wrapped(&self.name)])),
            ("insertion".to_string(), text(id)),
            ("hover_event".to_string(), Tag::Compound(hover)),
        ]);
        let title = Text::translate("chat.square_brackets", vec![Text::raw(inner)]);
        title.colored(TEXT_COLORS[self.color])
    }
}

/// Элемент списка компонентов всегда составной: так все они одного типа.
fn wrapped(component: &Tag) -> Tag {
    match component {
        Tag::Compound(_) => component.clone(),
        other => Tag::Compound(vec![("text".to_string(), other.clone())]),
    }
}

/// Пакет одному игроку.
pub type Addressed = (u128, Vec<u8>);

#[derive(Default)]
pub struct Bossbars {
    bars: BTreeMap<String, Bar>,
    outbox: Vec<Addressed>,
    dirty: bool,
}

impl Bossbars {
    pub fn get(&self, id: &str) -> Option<&Bar> {
        self.bars.get(id)
    }

    pub fn bars(&self) -> impl ExactSizeIterator<Item = (&String, &Bar)> {
        self.bars.iter()
    }

    pub fn take_packets(&mut self) -> Vec<Addressed> {
        std::mem::take(&mut self.outbox)
    }

    /// `false`, если такая полоса уже есть.
    pub fn create(&mut self, id: &str, uuid: u128, name: Tag) -> bool {
        if self.bars.contains_key(id) {
            return false;
        }
        let bar = Bar {
            uuid,
            name,
            color: WHITE,
            overlay: 0,
            value: 0,
            max: 100,
            visible: true,
            flags: 0,
            players: BTreeSet::new(),
        };
        self.bars.insert(id.to_string(), bar);
        self.dirty = true;
        true
    }

    fn send(outbox: &mut Vec<Addressed>, bar: &Bar, packet: &[u8]) {
        outbox.extend(bar.players.iter().map(|&player| (player, packet.to_vec())));
    }

    pub fn remove(&mut self, id: &str) {
        if let Some(bar) = self.bars.remove(id) {
            if bar.visible {
                Self::send(&mut self.outbox, &bar, &play::boss_remove(bar.uuid));
            }
            self.dirty = true;
        }
    }

    /// Меняет полосу и сообщает игрокам о том, что стало другим.
    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut Bar)) {
        let Some(bar) = self.bars.get_mut(id) else {
            return;
        };
        let before = bar.clone();
        change(bar);
        self.dirty = true;
        let outbox = &mut self.outbox;
        if before.visible != bar.visible {
            let packet = if bar.visible {
                bar.add_packet()
            } else {
                play::boss_remove(bar.uuid)
            };
            Self::send(outbox, bar, &packet);
        }
        // ушедшим из списка полоса убирается, пришедшим показывается
        for &gone in before.players.difference(&bar.players) {
            if before.visible {
                outbox.push((gone, play::boss_remove(bar.uuid)));
            }
        }
        if !bar.visible {
            return;
        }
        for &fresh in bar.players.difference(&before.players) {
            outbox.push((fresh, bar.add_packet()));
        }
        let kept: Vec<u128> = bar
            .players
            .intersection(&before.players)
            .copied()
            .collect();
        let mut updates = Vec::new();
        if before.progress() != bar.progress() {
            updates.push(play::boss_progress(bar.uuid, bar.progress()));
        }
        if before.name != bar.name {
            updates.push(play::boss_name(bar.uuid, &bar.name));
        }
        if (before.color, before.overlay) != (bar.color, bar.overlay) {
            let (color, overlay) = (bar.color as i32, bar.overlay as i32);
            updates.push(play::boss_style(bar.uuid, color, overlay));
        }
        if before.visible {
            for packet in updates {
                outbox.extend(kept.iter().map(|&player| (player, packet.clone())));
            }
        }
    }

    /// Полосы вошедшего игрока.
    pub fn greet(&self, player: u128) -> Vec<Vec<u8>> {
        self.bars
            .values()
            .filter(|bar| bar.visible && bar.players.contains(&player))
            .map(Bar::add_packet)
            .collect()
    }

    pub fn save_if_changed(&mut self) -> Option<Tag> {
        std::mem::take(&mut self.dirty).then(|| self.save())
    }

    fn save(&self) -> Tag {
        let flag = |v: bool| Tag::Byte(i8::from(v));
        let text = |v: &str| Tag::String(v.to_string());
        let bars = self.bars.iter().map(|(id, bar)| {
            let players = bar.players.iter().map(|&uuid| uuid_tag(uuid));
            let fields = vec![
                ("Name", bar.name.clone()),
                ("Visible", flag(bar.visible)),
                ("Value", Tag::Int(bar.value)),
                ("Max", Tag::Int(bar.max)),
                ("Color", text(COLORS[bar.color])),
                ("Overlay", text(OVERLAYS[bar.overlay])),
                ("DarkenScreen", flag(bar.flags & 1 != 0)),
                ("PlayBossMusic", flag(bar.flags & 2 != 0)),
                ("CreateWorldFog", flag(bar.flags & 4 != 0)),
                ("Players", Tag::List(players.collect())),
            ];
            let fields = fields.into_iter().map(|(n, v)| (n.to_string(), v));
            (id.clone(), Tag::Compound(fields.collect()))
        });
        Tag::Compound(bars.collect())
    }

    /// `uuid` дает каждой полосе новое имя в сети, как у ванили при загрузке.
    pub fn load(data: &Tag, mut uuid: impl FnMut() -> u128) -> Self {
        let mut loaded = Self::default();
        let Tag::Compound(bars) = data else {
            return loaded;
        };
        for (id, tag) in bars {
            let Some(name) = tag.get("Name") else {
                continue;
            };
            let number = |field: &str, default: i32| match tag.get(field) {
                Some(&Tag::Int(v)) => v,
                _ => default,
            };
            let flag = |field: &str| matches!(tag.get(field), Some(&Tag::Byte(v)) if v != 0);
            let listed = |field: &str, names: &[&str], default: usize| {
                let value = tag.get(field).and_then(Tag::as_str);
                value
                    .and_then(|v| names.iter().position(|&n| n == v))
                    .unwrap_or(default)
            };
            let players = tag.get("Players").and_then(Tag::as_list).unwrap_or(&[]);
            let players = players.iter().filter_map(uuid_of);
            let bar = Bar {
                uuid: uuid(),
                name: name.clone(),
                color: listed("Color", &COLORS, WHITE),
                overlay: listed("Overlay", &OVERLAYS, 0),
                value: number("Value", 0),
                max: number("Max", 100).max(1),
                visible: flag("Visible"),
                flags: u8::from(flag("DarkenScreen"))
                    | u8::from(flag("PlayBossMusic")) << 1
                    | u8::from(flag("CreateWorldFog")) << 2,
                players: players.collect(),
            };
            loaded.bars.insert(id.clone(), bar);
        }
        loaded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_hear_only_about_visible_changes() {
        let mut bars = Bossbars::default();
        assert!(bars.create("minecraft:a", 1, Tag::String("A".into())));
        assert!(!bars.create("minecraft:a", 2, Tag::String("B".into())));
        bars.change("minecraft:a", |b| {
            b.players.insert(7);
        });
        assert_eq!(bars.take_packets().len(), 1);
        bars.change("minecraft:a", |b| b.value = 50);
        assert_eq!(bars.take_packets().len(), 1);
        bars.change("minecraft:a", |b| b.visible = false);
        assert_eq!(bars.take_packets().len(), 1);
        bars.change("minecraft:a", |b| b.value = 10);
        assert!(bars.take_packets().is_empty());
        assert!(bars.greet(7).is_empty());
        bars.change("minecraft:a", |b| b.visible = true);
        assert_eq!(bars.greet(7).len(), 1);
        let saved = bars.save_if_changed().expect("менялось");
        let loaded = Bossbars::load(&saved, || 5);
        assert_eq!(loaded.save(), saved);
    }
}
