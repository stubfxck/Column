//! Стопки предметов на сервере: наибольший размер, вид в пакетах и в NBT мира.
//!
//! Компоненты приходят двумя путями. От клиента в сетевом виде: сервер их не разбирает и хранит в
//! NBT под своим ключом `column:components`, который ваниль пропускает. Из мира и построек в виде
//! NBT `components`: он сохраняется дословно.

use crate::registries::Registries;
use column_protocol::item::{ItemStack, Patch};
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use std::sync::Arc;

const OWN: &str = "column:components";

/// Что сервер знает о предметах.
pub struct Items {
    names: Vec<String>,
    ids: FxHashMap<String, i32>,
    max_stack: Vec<i32>,
    /// Типы компонентов по номерам.
    components: Vec<String>,
    max_stack_type: i32,
}

/// Непустая стопка.
#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    pub item: i32,
    pub count: i32,
    pub components: Patch,
    /// `components` из NBT мира.
    pub saved: Option<Arc<Tag>>,
}

impl Stack {
    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            components: Patch::default(),
            saved: None,
        }
    }

    /// `isSameItemSameComponents`.
    pub fn same(&self, other: &Self) -> bool {
        self.item == other.item && self.components == other.components && self.saved == other.saved
    }

    pub fn from_wire(wire: ItemStack) -> Self {
        Self {
            item: wire.item,
            count: wire.count,
            components: wire.components,
            saved: None,
        }
    }

    pub fn wire(&self) -> ItemStack {
        ItemStack {
            item: self.item,
            count: self.count,
            components: self.components.clone(),
        }
    }
}

fn by_id(registries: &Registries, registry: &str) -> Vec<String> {
    let mut entries: Vec<(&str, i32)> = registries.entries(registry).collect();
    entries.sort_by_key(|e| e.1);
    entries.into_iter().map(|e| e.0.to_string()).collect()
}

fn path(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

impl Items {
    pub fn load(data: &DataDir, registries: &Registries) -> Result<Self, String> {
        let names = by_id(registries, "item");
        let components = by_id(registries, "data_component_type");
        let max_stack = names
            .iter()
            .map(|name| {
                let report = data.report(&format!("minecraft/components/item/{}", path(name)))?;
                report["components"]["minecraft:max_stack_size"]
                    .as_i64()
                    .map(|n| n as i32)
                    .ok_or_else(|| format!("у предмета {name} нет max_stack_size"))
            })
            .collect::<Result<_, String>>()?;
        let ids = names.iter().cloned().zip(0..).collect();
        let max_stack_type = registries.id("data_component_type", "minecraft:max_stack_size")?;
        Ok(Self {
            names,
            ids,
            max_stack,
            components,
            max_stack_type,
        })
    }

    pub fn id(&self, name: &str) -> Option<i32> {
        self.ids.get(name).copied()
    }

    /// Имена предметов по порядку номеров.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub fn name(&self, item: i32) -> &str {
        usize::try_from(item)
            .ok()
            .and_then(|i| self.names.get(i))
            .map_or("minecraft:air", String::as_str)
    }

    /// Стопка, которую можно принять от клиента: предмет существует и их не больше положенного.
    pub fn fits(&self, stack: &Stack) -> bool {
        let known = usize::try_from(stack.item).is_ok_and(|i| i < self.names.len());
        known && (1..=self.max_stack(stack)).contains(&stack.count)
    }

    /// Наибольшая стопка с учетом компонента `max_stack_size`.
    pub fn max_stack(&self, stack: &Stack) -> i32 {
        let own = usize::try_from(stack.item)
            .ok()
            .and_then(|i| self.max_stack.get(i))
            .copied()
            .unwrap_or(64);
        let patch = &stack.components;
        if let Some((_, value)) = patch.added.iter().find(|c| c.0 == self.max_stack_type) {
            let mut r = column_protocol::wire::Reader::new(value);
            return r.varint().unwrap_or(own);
        }
        if patch.removed.contains(&self.max_stack_type) {
            return 1;
        }
        stack
            .saved
            .as_ref()
            .and_then(|c| c.get("minecraft:max_stack_size"))
            .and_then(Tag::as_int)
            .unwrap_or(own)
    }

    /// Предмет хранится внутри предметов: шалкеры в шалкер не кладутся.
    pub fn fits_in_container_items(&self, item: i32) -> bool {
        !self.name(item).ends_with("shulker_box")
    }

    /// Стопка из записи списка `Items`: номер слота и предмет.
    pub fn read(&self, tag: &Tag) -> Option<(usize, Stack)> {
        let slot =
            usize::try_from(tag.get("Slot").and_then(Tag::as_int).unwrap_or(0) & 0xff).ok()?;
        let item = *self.ids.get(tag.get("id")?.as_str()?)?;
        let count = tag.get("count").and_then(Tag::as_int).unwrap_or(1);
        if count <= 0 {
            return None;
        }
        let mut stack = Stack::new(item, count);
        stack.saved = tag.get("components").cloned().map(Arc::new);
        if let Some(own) = tag.get(OWN) {
            stack.components = self.read_patch(own);
        }
        Some((slot, stack))
    }

    /// Запись списка `Items`.
    pub fn write(&self, slot: usize, stack: &Stack) -> Tag {
        let mut fields = vec![
            ("Slot".to_string(), Tag::Byte(slot as i8)),
            ("id".to_string(), Tag::String(self.name(stack.item).into())),
            ("count".to_string(), Tag::Int(stack.count)),
        ];
        if let Some(saved) = &stack.saved {
            fields.push(("components".to_string(), (**saved).clone()));
        }
        if stack.components != Patch::default() {
            fields.push((OWN.to_string(), self.write_patch(&stack.components)));
        }
        Tag::Compound(fields)
    }

    fn component_name(&self, id: i32) -> Tag {
        let name = usize::try_from(id)
            .ok()
            .and_then(|i| self.components.get(i));
        Tag::String(name.cloned().unwrap_or_default())
    }

    fn component_id(&self, name: Option<&Tag>) -> Option<i32> {
        let name = name?.as_str()?;
        let id = self.components.iter().position(|c| c == name)?;
        Some(id as i32)
    }

    /// Свои компоненты пишутся по именам: номера меняются от версии к версии.
    fn write_patch(&self, patch: &Patch) -> Tag {
        let added = patch
            .added
            .iter()
            .map(|(id, value)| {
                Tag::Compound(vec![
                    ("type".into(), self.component_name(*id)),
                    ("value".into(), Tag::ByteArray(value.clone())),
                ])
            })
            .collect();
        let removed = patch
            .removed
            .iter()
            .map(|&id| self.component_name(id))
            .collect();
        Tag::Compound(vec![
            ("added".into(), Tag::List(added)),
            ("removed".into(), Tag::List(removed)),
        ])
    }

    fn read_patch(&self, tag: &Tag) -> Patch {
        let list = |name: &str| match tag.get(name) {
            Some(Tag::List(entries)) => entries.as_slice(),
            _ => &[],
        };
        let mut patch = Patch::default();
        for entry in list("added") {
            if let Some(id) = self.component_id(entry.get("type"))
                && let Some(Tag::ByteArray(value)) = entry.get("value")
            {
                patch.added.push((id, value.clone()));
            }
        }
        for name in list("removed") {
            patch.removed.extend(self.component_id(Some(name)));
        }
        patch.added.sort_by_key(|c| c.0);
        patch.removed.sort_unstable();
        patch
    }
}
