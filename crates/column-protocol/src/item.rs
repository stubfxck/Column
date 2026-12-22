//! `ItemStack` на проводе. Значения компонентов сервер не разбирает: клиент присылает их в
//! `SET_CREATIVE_MODE_SLOT` с длиной перед каждым (`DELIMITED_STREAM_CODEC`), а получает теми же
//! байтами без длины.

use crate::Result;
use crate::wire::{Reader, Writer};

/// Больше компонентов у предмета не бывает: всего их типов около сотни.
const MOST_COMPONENTS: i32 = 256;

/// Отличия от обычных компонентов предмета (`DataComponentPatch`), по возрастанию номера типа.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    /// Номер типа и значение в сетевом виде.
    pub added: Vec<(i32, Vec<u8>)>,
    pub removed: Vec<i32>,
}

/// Непустая стопка предметов.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStack {
    /// Номер в реестре `minecraft:item`.
    pub item: i32,
    pub count: i32,
    pub components: Patch,
}

impl ItemStack {
    /// Стопка с обычными компонентами.
    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            components: Patch::default(),
        }
    }

    /// `OPTIONAL_UNTRUSTED_STREAM_CODEC`: стопка от клиента, пустая при нуле предметов.
    pub fn read_untrusted(r: &mut Reader) -> Result<Option<Self>> {
        let count = r.varint()?;
        if count <= 0 {
            return Ok(None);
        }
        let item = r.varint()?;
        let added = r.varint()?;
        let removed = r.varint()?;
        if !(0..=MOST_COMPONENTS).contains(&added) || !(0..=MOST_COMPONENTS).contains(&removed) {
            return Err(format!("компонентов {added} и {removed}"));
        }
        let mut components = Patch::default();
        for _ in 0..added {
            let kind = r.varint()?;
            let len = usize::try_from(r.varint()?).map_err(|_| "длина компонента")?;
            components.added.push((kind, r.take(len)?.to_vec()));
        }
        for _ in 0..removed {
            components.removed.push(r.varint()?);
        }
        components.added.sort_by_key(|c| c.0);
        components.removed.sort_unstable();
        Ok(Some(Self {
            item,
            count,
            components,
        }))
    }

    /// `OPTIONAL_STREAM_CODEC`: стопка клиенту.
    pub fn write(w: &mut Writer, stack: Option<&Self>) {
        let Some(stack) = stack.filter(|s| s.count > 0) else {
            w.varint(0);
            return;
        };
        w.varint(stack.count);
        w.varint(stack.item);
        w.varint(stack.components.added.len() as i32);
        w.varint(stack.components.removed.len() as i32);
        for (kind, value) in &stack.components.added {
            w.varint(*kind);
            w.bytes(value);
        }
        for kind in &stack.components.removed {
            w.varint(*kind);
        }
    }
}
