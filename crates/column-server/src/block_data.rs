//! Что блок-сущность отдает предмету при поломке и берет у него при постановке
//! (`BlockEntity.collectComponents` и `applyImplicitComponents`).

use column_protocol::wire::{Reader, Writer};
use column_worldgen::nbt::{self, Tag};

use crate::component_wire;
use crate::items::{Items, Stack};

/// Цвета краски по номерам (`DyeColor`).
pub const DYES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

const BRICK: &str = "minecraft:brick";

/// Все компоненты, которые блок умеет отдать предмету.
pub fn carried() -> [String; 6] {
    [
        "custom_name",
        "lock",
        "container",
        "container_loot",
        "banner_patterns",
        "pot_decorations",
    ]
    .map(|name| format!("minecraft:{name}"))
}

/// Виды блоков, хранящих список предметов.
fn holds_items(kind: &str) -> bool {
    matches!(
        kind,
        "chest"
            | "trapped_chest"
            | "copper_chest"
            | "weathering_copper_chest"
            | "barrel"
            | "shulker_box"
            | "hopper"
            | "dispenser"
            | "dropper"
            | "crafter"
    )
}

fn cooks(kind: &str) -> bool {
    matches!(
        kind,
        "furnace" | "blast_furnace" | "smoker" | "brewing_stand"
    )
}

fn network(tag: &Tag) -> Vec<u8> {
    let mut out = Vec::new();
    nbt::write_network(tag, &mut out);
    out
}

fn text(value: &str) -> Tag {
    Tag::String(value.into())
}

impl Items {
    /// Переносит на стопку то из данных блока, что перечислено (`copy_components`).
    pub fn collect(&self, data: &Tag, include: &[String], stack: &mut Stack) {
        for name in include {
            let Some(kind) = self.component_kind(name) else {
                continue;
            };
            if let Some(value) = self.collected(data, name) {
                self.set_component(stack, kind, Some(value));
            }
        }
    }

    /// Компонент из данных блока в сетевом и сохраняемом виде. `None`: обычный для предмета.
    fn collected(&self, data: &Tag, name: &str) -> Option<(Vec<u8>, Tag)> {
        let same = |field: &str| data.get(field).map(|tag| (network(tag), tag.clone()));
        match name {
            "minecraft:custom_name" => same("CustomName").or_else(|| same("custom_name")),
            "minecraft:lock" => same("lock"),
            "minecraft:container" => self.contained(data),
            "minecraft:container_loot" => {
                let table = data.get("LootTable")?.as_str()?;
                let mut fields = vec![("loot_table".to_string(), text(table))];
                if let Some(&Tag::Long(seed)) = data.get("LootTableSeed")
                    && seed != 0
                {
                    fields.push(("seed".to_string(), Tag::Long(seed)));
                }
                let tag = Tag::Compound(fields);
                Some((network(&tag), tag))
            }
            "minecraft:banner_patterns" => self.layers(data.get("patterns")?),
            "minecraft:pot_decorations" => self.sherds(data.get("sherds")?),
            _ => None,
        }
    }

    /// `ItemContainerContents`: ячейки до последней занятой.
    fn contained(&self, data: &Tag) -> Option<(Vec<u8>, Tag)> {
        let list: Vec<(usize, Stack)> = match data.get("Items") {
            Some(Tag::List(entries)) => entries.iter().filter_map(|e| self.read(e)).collect(),
            _ => data
                .get("item")
                .and_then(|e| self.read(e))
                .into_iter()
                .collect(),
        };
        let size = list.iter().map(|entry| entry.0).max()? + 1;
        let mut w = Writer::new();
        w.varint(size as i32);
        let mut saved = Vec::new();
        for slot in 0..size {
            let found = list.iter().find(|entry| entry.0 == slot);
            w.bool(found.is_some());
            let Some((_, stack)) = found else {
                continue;
            };
            let patch = &stack.components;
            w.varint(stack.item);
            w.varint(stack.count);
            w.varint(patch.added.len() as i32);
            w.varint(patch.removed.len() as i32);
            for (kind, value) in &patch.added {
                w.varint(*kind);
                w.bytes(value);
            }
            for &kind in &patch.removed {
                w.varint(kind);
            }
            saved.push(Tag::Compound(vec![
                ("slot".to_string(), Tag::Int(slot as i32)),
                ("item".to_string(), self.write_item(stack)),
            ]));
        }
        Some((w.into_vec(), Tag::List(saved)))
    }

    /// Сколько узоров на знамени.
    pub fn banner_layers(&self, stack: &Stack) -> usize {
        match self.patterns(stack) {
            Some(Tag::List(layers)) => layers.len(),
            _ => 0,
        }
    }

    /// Зловещее знамя капитана дозора.
    pub fn ominous_banner(&self) -> Option<Stack> {
        let mut banner = Stack::new(self.id("minecraft:white_banner")?, 1);
        for (pattern, color) in [
            ("rhombus", "cyan"),
            ("stripe_bottom", "light_gray"),
            ("stripe_center", "gray"),
            ("border", "light_gray"),
            ("stripe_middle", "black"),
            ("half_horizontal", "light_gray"),
            ("circle", "light_gray"),
            ("border", "black"),
        ] {
            let name = format!("minecraft:{pattern}");
            let number = self.banner_patterns().iter().position(|p| *p == name)?;
            self.add_banner_layer(&mut banner, number as i32, color)?;
        }
        Some(banner)
    }

    /// Дописывает на знамя узор (`LoomMenu.setupResultSlot`).
    pub fn add_banner_layer(&self, stack: &mut Stack, pattern: i32, color: &str) -> Option<()> {
        let mut list = match self.patterns(stack) {
            Some(Tag::List(layers)) => layers,
            _ => Vec::new(),
        };
        let pattern = self.banner_patterns().get(usize::try_from(pattern).ok()?)?;
        list.push(Tag::Compound(vec![
            ("pattern".to_string(), text(pattern)),
            ("color".to_string(), text(color)),
        ]));
        let value = self.layers(&Tag::List(list))?;
        let kind = self.component_kind("minecraft:banner_patterns")?;
        self.set_component(stack, kind, Some(value));
        Some(())
    }

    fn layers(&self, patterns: &Tag) -> Option<(Vec<u8>, Tag)> {
        let Tag::List(layers) = patterns else {
            return None;
        };
        if layers.is_empty() {
            return None;
        }
        let mut w = Writer::new();
        w.varint(layers.len() as i32);
        for layer in layers {
            let pattern = layer.get("pattern")?.as_str()?;
            let color = layer.get("color")?.as_str()?;
            let number = self.banner_patterns().iter().position(|p| p == pattern)?;
            w.varint(number as i32 + 1);
            w.varint(DYES.iter().position(|&d| d == color)? as i32);
        }
        Some((w.into_vec(), patterns.clone()))
    }

    fn sherds(&self, sherds: &Tag) -> Option<(Vec<u8>, Tag)> {
        let Tag::List(names) = sherds else {
            return None;
        };
        if names.iter().all(|n| n.as_str() == Some(BRICK)) {
            return None;
        }
        let mut w = Writer::new();
        w.varint(names.len() as i32);
        for name in names {
            w.varint(self.id(name.as_str()?)?);
        }
        Some((w.into_vec(), sherds.clone()))
    }

    /// Поля данных, которые поставленный блок берет у предмета.
    pub fn block_fields(&self, kind: &str, stack: &Stack) -> Vec<(&'static str, Tag)> {
        let mut fields = Vec::new();
        let storage = holds_items(kind);
        let container = storage || cooks(kind);
        let banner = matches!(kind, "banner" | "wall_banner");
        let pot = kind == "decorated_pot";
        let skull = kind.ends_with("skull") || kind.ends_with("player_head");
        let named = container || banner || matches!(kind, "enchantment_table" | "beacon") || skull;
        if named && let Some(name) = self.custom_name(stack) {
            let field = if skull { "custom_name" } else { "CustomName" };
            fields.push((field, name));
        }
        if (container || kind == "beacon")
            && let Some(lock) = self.saved_component(stack, "minecraft:lock")
        {
            fields.push(("lock", lock.clone()));
        }
        if container && let Some(items) = self.contents(stack) {
            let list = items
                .iter()
                .map(|(slot, stack)| self.write(*slot, stack))
                .collect();
            fields.push(("Items", Tag::List(list)));
        }
        if (storage || pot)
            && let Some(loot) = self.saved_component(stack, "minecraft:container_loot")
            && let Some(table) = loot.get("loot_table")
        {
            fields.push(("LootTable", table.clone()));
            if let Some(seed) = loot.get("seed") {
                fields.push(("LootTableSeed", seed.clone()));
            }
        }
        if banner && let Some(patterns) = self.patterns(stack) {
            fields.push(("patterns", patterns));
        }
        if pot {
            if let Some(sherds) = self.decorations(stack) {
                fields.push(("sherds", sherds));
            }
            if let Some((_, held)) = self.contents(stack).and_then(|i| i.into_iter().next()) {
                fields.push(("item", self.write_item(&held)));
            }
        }
        fields
    }

    fn saved_component<'a>(&self, stack: &'a Stack, name: &str) -> Option<&'a Tag> {
        self.component(stack, self.component_kind(name)?).1
    }

    fn wire_component<'a>(&self, stack: &'a Stack, name: &str) -> Option<&'a [u8]> {
        self.component(stack, self.component_kind(name)?).0
    }

    /// Ячейки компонента `container`. Предмет из творческого набора несет только сетевые
    /// байты: у вложенных значений нет длин, они проходятся по своему формату.
    pub fn contents(&self, stack: &Stack) -> Option<Vec<(usize, Stack)>> {
        if let Some(Tag::List(entries)) = self.saved_component(stack, "minecraft:container") {
            let read = entries.iter().filter_map(|entry| {
                let slot = usize::try_from(entry.get("slot")?.as_int()?).ok()?;
                let (_, item) = self.read(entry.get("item")?)?;
                Some((slot, item))
            });
            return Some(read.collect());
        }
        let mut r = Reader::new(self.wire_component(stack, "minecraft:container")?);
        let mut out = Vec::new();
        for slot in 0..r.varint().ok()?.min(256) {
            if !r.bool().ok()? {
                continue;
            }
            let mut stack = Stack::new(r.varint().ok()?, r.varint().ok()?);
            let (added, removed) = (r.varint().ok()?, r.varint().ok()?);
            // неразобранный формат: что уже прочитано, остается
            let patched = (0..added).try_for_each(|_| {
                let kind = r.varint().ok()?;
                let value = component_wire::value(self, kind, &mut r)?;
                stack.components.added.push((kind, value.to_vec()));
                Some(())
            });
            let patched = patched.and_then(|()| {
                (0..removed).try_for_each(|_| {
                    stack.components.removed.push(r.varint().ok()?);
                    Some(())
                })
            });
            out.push((slot as usize, stack));
            if patched.is_none() {
                break;
            }
        }
        Some(out)
    }

    /// Флаг без верхнего узора, одной штукой (`CauldronInteractions.bannerInteraction`);
    /// `None`, если узоров нет.
    pub fn without_top_pattern(&self, stack: &Stack) -> Option<Stack> {
        let Some(Tag::List(mut layers)) = self.patterns(stack) else {
            return None;
        };
        layers.pop()?;
        let kind = self.component_kind("minecraft:banner_patterns")?;
        let mut clean = stack.clone();
        clean.count = 1;
        self.set_component(&mut clean, kind, self.layers(&Tag::List(layers)));
        Some(clean)
    }

    fn patterns(&self, stack: &Stack) -> Option<Tag> {
        if let Some(saved) = self.saved_component(stack, "minecraft:banner_patterns") {
            return Some(saved.clone());
        }
        let mut r = Reader::new(self.wire_component(stack, "minecraft:banner_patterns")?);
        let mut layers = Vec::new();
        for _ in 0..r.varint().ok()?.min(16) {
            // свой узор прямо в пакете (номер 0) прислать можно только данными
            let number = usize::try_from(r.varint().ok()? - 1).ok()?;
            let pattern = self.banner_patterns().get(number)?;
            let color = DYES.get(usize::try_from(r.varint().ok()?).ok()?)?;
            layers.push(Tag::Compound(vec![
                ("pattern".to_string(), text(pattern)),
                ("color".to_string(), text(color)),
            ]));
        }
        Some(Tag::List(layers))
    }

    fn decorations(&self, stack: &Stack) -> Option<Tag> {
        if let Some(saved) = self.saved_component(stack, "minecraft:pot_decorations") {
            return Some(saved.clone());
        }
        let mut r = Reader::new(self.wire_component(stack, "minecraft:pot_decorations")?);
        let count = r.varint().ok()?.min(4);
        let names = (0..count).map(|_| Some(text(self.name(r.varint().ok()?))));
        names.collect::<Option<Vec<_>>>().map(Tag::List)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registries::Registries;
    use column_worldgen::data::DataDir;

    /// Байты `ItemContainerContents` самой ванили: все предметы читаются, и каждый со
    /// всеми своими отличиями.
    #[test]
    fn nested_items_are_read_from_vanilla_bytes() {
        let Some(data) = DataDir::vanilla() else {
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let golden = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/contents.txt");
        let golden = std::fs::read_to_string(golden).unwrap();
        let kind = items.component_kind("minecraft:container").unwrap();
        let mut failures = Vec::new();
        for (case, line) in golden.lines().enumerate() {
            let mut parts = line.split(' ');
            let hex = parts.next().unwrap();
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
            let wire: Vec<u8> = (0..hex.len()).step_by(2).map(byte).collect();
            let mut boxed = Stack::new(items.id("minecraft:shulker_box").unwrap(), 1);
            boxed.components.added.push((kind, wire));
            let got: Vec<String> = items
                .contents(&boxed)
                .unwrap_or_default()
                .iter()
                .map(|(slot, s)| {
                    let patch = s.components.added.len() + s.components.removed.len();
                    format!("{slot}:{}:{}:{patch}", s.item, s.count)
                })
                .collect();
            let want: Vec<&str> = parts.collect();
            if got != want {
                failures.push(format!("{case}: {got:?} вместо {want:?}"));
            }
        }
        assert!(
            failures.is_empty(),
            "{} расхождений:\n{}",
            failures.len(),
            failures[..failures.len().min(12)].join("\n")
        );
    }

    #[test]
    fn block_data_travels_to_the_item_and_back() {
        let Some(data) = DataDir::vanilla() else {
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let id = |name: &str| items.id(name).unwrap();

        let mut sword = Stack::new(id("minecraft:diamond_sword"), 1);
        items.set_damage(&mut sword, 7);
        items.set_custom_name(&mut sword, Some("Клинок"));
        let stone = Stack::new(id("minecraft:stone"), 64);
        let list = vec![items.write(2, &stone), items.write(20, &sword)];
        let chest = Tag::Compound(vec![
            ("CustomName".to_string(), text("Склад")),
            ("Items".to_string(), Tag::List(list.clone())),
        ]);
        let include = ["minecraft:custom_name", "minecraft:container"].map(String::from);
        let mut boxed = Stack::new(id("minecraft:shulker_box"), 1);
        items.collect(&chest, &include, &mut boxed);
        assert_eq!(boxed.components.added.len(), 2);
        let fields = items.block_fields("shulker_box", &boxed);
        assert_eq!(
            fields,
            vec![("CustomName", text("Склад")), ("Items", Tag::List(list))]
        );

        // пустой ящик остается обычным предметом
        let empty = Tag::Compound(vec![("Items".to_string(), Tag::List(Vec::new()))]);
        let mut plain = Stack::new(id("minecraft:shulker_box"), 1);
        items.collect(&empty, &include, &mut plain);
        assert_eq!(plain, Stack::new(id("minecraft:shulker_box"), 1));

        let layer = Tag::Compound(vec![
            ("pattern".to_string(), text("minecraft:creeper")),
            ("color".to_string(), text("red")),
        ]);
        let banner = Tag::Compound(vec![("patterns".to_string(), Tag::List(vec![layer]))]);
        let include = ["minecraft:banner_patterns".to_string()];
        let mut flag = Stack::new(id("minecraft:white_banner"), 1);
        items.collect(&banner, &include, &mut flag);
        let want = banner.get("patterns").unwrap().clone();
        assert_eq!(
            items.block_fields("banner", &flag),
            vec![("patterns", want.clone())]
        );
        // предмет из творческого набора несет только сетевые байты
        flag.saved = None;
        assert_eq!(
            items.block_fields("wall_banner", &flag),
            vec![("patterns", want)]
        );
    }
}
