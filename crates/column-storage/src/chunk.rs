//! Чанк в NBT так, как его пишет и читает ваниль 26.2 (`SerializableChunkData`).
//!
//! Данные о постройках (`structures`) не пишутся: генератор вычисляет их из зерна заново. Для
//! недостроенных чанков в теге `column:heights` лежат карты высот генератора без изменений, чтобы
//! после загрузки он вел себя так же, как если бы чанк оставался в памяти.

use std::collections::HashMap;
use std::sync::Arc;

use column_nbt::Tag;
use column_worldgen::blocks::StateId;
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, ChunkData, Heightmap};
use column_worldgen::fluid;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::light::ChunkLight;
use column_worldgen::paged::Paged;
use column_worldgen::service::StoredChunk;
use column_worldgen::ticks::SavedTick;

use crate::{DATA_VERSION, Result};

const HEIGHTS_TAG: &str = "column:heights";

/// Карты высот, которые ваниль хранит для чанка от стадии карверов и дальше.
const SAVED_MAPS: [(&str, Heightmap); 4] = [
    ("OCEAN_FLOOR", Heightmap::OceanFloor),
    ("WORLD_SURFACE", Heightmap::WorldSurface),
    ("MOTION_BLOCKING", Heightmap::MotionBlocking),
    (
        "MOTION_BLOCKING_NO_LEAVES",
        Heightmap::MotionBlockingNoLeaves,
    ),
];

/// Таблицы для перевода чанков в NBT и обратно.
pub struct ChunkFormat {
    data: Arc<BlockData>,
    min_y: i32,
    height: usize,
    /// Есть ли в измерении небесный свет.
    sky: bool,
    /// Полное имя биома -> имя, под которым его хранит чанк.
    biomes: HashMap<String, &'static str>,
    /// Тип блок-сущности по номеру блока.
    block_entities: FxHashMap<u32, String>,
}

fn compound(entries: Vec<(&str, Tag)>) -> Tag {
    Tag::Compound(
        entries
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

fn text(s: &str) -> Tag {
    Tag::String(s.to_string())
}

fn list<'a>(tag: &'a Tag, key: &str) -> &'a [Tag] {
    tag.get(key).and_then(Tag::as_list).unwrap_or_default()
}

fn int(tag: &Tag, key: &str) -> Result<i32> {
    tag.get(key)
        .and_then(Tag::as_int)
        .ok_or_else(|| format!("нет числа {key}"))
}

fn string<'a>(tag: &'a Tag, key: &str) -> Result<&'a str> {
    tag.get(key)
        .and_then(Tag::as_str)
        .ok_or_else(|| format!("нет строки {key}"))
}

/// `SavedTick`: порядок в списке задает порядок выполнения равных по сроку и приоритету.
fn tick_tags<'a>(ticks: &[SavedTick], name: impl Fn(u32) -> &'a str) -> Vec<Tag> {
    ticks
        .iter()
        .map(|tick| {
            let (x, y, z) = tick.pos;
            compound(vec![
                ("i", text(name(tick.block))),
                ("x", Tag::Int(x)),
                ("y", Tag::Int(y)),
                ("z", Tag::Int(z)),
                ("t", Tag::Int(tick.delay)),
                ("p", Tag::Int(i32::from(tick.priority))),
            ])
        })
        .collect()
}

/// Обратное к [`tick_tags`]; `None`, если имя неизвестно.
fn read_tick(tag: &Tag, kind: impl Fn(&str) -> Option<u32>) -> Result<Option<SavedTick>> {
    let pos = (int(tag, "x")?, int(tag, "y")?, int(tag, "z")?);
    let Some(block) = kind(string(tag, "i")?) else {
        return Ok(None);
    };
    let priority = int(tag, "p").unwrap_or(0).clamp(-3, 3);
    Ok(Some(SavedTick {
        pos,
        block,
        delay: int(tag, "t").unwrap_or(0),
        priority: priority as i8,
    }))
}

/// Число бит на номер в палитре из `len` записей.
fn bits_for(len: usize) -> u32 {
    usize::BITS - len.saturating_sub(1).leading_zeros()
}

/// Числа по `bits` бит в длинных словах без переноса через границу (`SimpleBitStorage`).
fn pack(values: impl Iterator<Item = u64>, bits: u32) -> Vec<i64> {
    let per_long = (64 / bits) as usize;
    let mut out = Vec::new();
    for (i, value) in values.enumerate() {
        if i % per_long == 0 {
            out.push(0u64);
        }
        *out.last_mut().unwrap() |= value << ((i % per_long) as u32 * bits);
    }
    out.into_iter().map(|v| v as i64).collect()
}

fn unpack(data: &[i64], bits: u32, count: usize) -> Result<impl Iterator<Item = u64> + '_> {
    let per_long = (64 / bits) as usize;
    if data.len() != count.div_ceil(per_long) {
        return Err(format!(
            "упакованных слов {}, по {bits} бит их должно быть {}",
            data.len(),
            count.div_ceil(per_long)
        ));
    }
    let mask = (1u64 << bits) - 1;
    Ok((0..count)
        .map(move |i| (data[i / per_long] as u64) >> ((i % per_long) as u32 * bits) & mask))
}

/// То же, что [`paletted`] пишет для одинаковых значений, без их перебора.
fn single(entry: Tag) -> Tag {
    compound(vec![("palette", Tag::List(vec![entry]))])
}

/// Палитра и упакованные номера (`PalettedContainer`): номера не нужны, если значение одно.
fn paletted<T: Copy + Eq + std::hash::Hash>(
    values: &[T],
    min_bits: u32,
    entry: impl Fn(T) -> Tag,
) -> Tag {
    let mut palette = Vec::new();
    let mut ids = FxHashMap::default();
    let indices: Vec<u64> = values
        .iter()
        .map(|&v| {
            *ids.entry(v).or_insert_with(|| {
                palette.push(v);
                palette.len() as u64 - 1
            })
        })
        .collect();
    let entries = palette.iter().map(|&v| entry(v)).collect();
    let mut out = vec![("palette", Tag::List(entries))];
    if palette.len() > 1 {
        let bits = bits_for(palette.len()).max(min_bits);
        out.push(("data", Tag::LongArray(pack(indices.into_iter(), bits))));
    }
    compound(out)
}

fn unpaletted<T: Copy>(
    tag: &Tag,
    min_bits: u32,
    out: &mut [T],
    entry: impl Fn(&Tag) -> Result<T>,
) -> Result<()> {
    let palette = list(tag, "palette")
        .iter()
        .map(entry)
        .collect::<Result<Vec<T>>>()?;
    let first = *palette.first().ok_or("пустая палитра")?;
    let Some(Tag::LongArray(data)) = tag.get("data") else {
        out.fill(first);
        return Ok(());
    };
    let bits = bits_for(palette.len()).max(min_bits).max(1);
    let count = out.len();
    for (slot, i) in out.iter_mut().zip(unpack(data, bits, count)?) {
        *slot = *palette.get(i as usize).ok_or("номер вне палитры чанка")?;
    }
    Ok(())
}

fn nibbles(values: &[u8]) -> Tag {
    let pairs = values.as_chunks::<2>().0;
    Tag::ByteArray(pairs.iter().map(|&[low, high]| low | high << 4).collect())
}

/// Единственный вариант палитры, если номеров у контейнера нет.
fn only_entry(tag: &Tag) -> Option<&Tag> {
    match list(tag, "palette") {
        [entry] if tag.get("data").is_none() => Some(entry),
        _ => None,
    }
}

/// Свет 26 секций из тегов секций. Ваниль не пишет небесный свет секций над самой верхней из
/// сохраненных: там он полный.
fn read_light(sections: &[Option<&Tag>], sky: bool) -> Result<ChunkLight> {
    let mut sky_light = Paged::filled(sections.len(), 0);
    let mut block_light = Paged::filled(sections.len(), 0);
    let mut above = true;
    for (i, section) in sections.iter().enumerate().rev() {
        for (key, out) in [
            ("SkyLight", &mut sky_light),
            ("BlockLight", &mut block_light),
        ] {
            match section.and_then(|s| s.get(key)) {
                Some(Tag::ByteArray(bytes)) if bytes.len() == 2048 => {
                    for (pair, &byte) in
                        out.page_mut(i).as_chunks_mut::<2>().0.iter_mut().zip(bytes)
                    {
                        pair[0] = byte & 15;
                        pair[1] = byte >> 4;
                    }
                    above &= key != "SkyLight";
                }
                Some(_) => return Err(format!("{key}: не 2048 байт")),
                None if sky && key == "SkyLight" && above => out.fill_page(i, 15),
                None => {}
            }
        }
    }
    Ok(ChunkLight {
        sky: sky_light,
        block: block_light,
    })
}

impl ChunkFormat {
    /// `biomes` это имена, под которыми чанк хранит биомы (без пространства имен).
    pub fn new(
        data: Arc<BlockData>,
        dir: &DataDir,
        dimension: &Dimension,
        biomes: impl IntoIterator<Item = &'static str>,
    ) -> Result<Self> {
        let report = dir.report("registries")?;
        let types: HashMap<i64, &str> = report
            .pointer("/minecraft:block_entity_type/entries")
            .and_then(|e| e.as_object())
            .ok_or("registries.json: нет типов блок-сущностей")?
            .iter()
            .filter_map(|(name, e)| Some((e.get("protocol_id")?.as_i64()?, name.as_str())))
            .collect();
        let mut block_entities = FxHashMap::default();
        for line in dir.derived("block_entities")?.lines() {
            let bad = || format!("block_entities.txt: {line}");
            let (name, kind) = line.split_once(' ').ok_or_else(bad)?;
            let block = data.reg.block_index(name).ok_or_else(bad)?;
            let kind = kind.parse().map_err(|_| bad())?;
            let name = types.get(&kind).ok_or_else(bad)?;
            block_entities.insert(block, name.to_string());
        }
        Ok(Self {
            data,
            min_y: dimension.vert.min_y,
            height: dimension.vert.height as usize,
            sky: dimension.sky_light,
            biomes: biomes.into_iter().map(|b| (full_id(b), b)).collect(),
            block_entities,
        })
    }

    fn sections(&self) -> usize {
        self.height / 16
    }

    fn state_tag(&self, state: StateId) -> Tag {
        let reg = &self.data.reg;
        let block = reg.block_of(state);
        let mut out = vec![("Name", text(&block.name))];
        if !block.properties.is_empty() {
            let properties = block
                .properties
                .iter()
                .map(|p| {
                    let value = reg.property(state, &p.name).unwrap_or_default();
                    (p.name.clone(), text(value))
                })
                .collect();
            out.push(("Properties", Tag::Compound(properties)));
        }
        compound(out)
    }

    fn state_of(&self, tag: &Tag) -> Result<StateId> {
        let reg = &self.data.reg;
        let name = string(tag, "Name")?;
        let mut state = reg
            .default_state(name)
            .ok_or_else(|| format!("неизвестный блок {name}"))?;
        if let Some(Tag::Compound(properties)) = tag.get("Properties") {
            for (property, value) in properties {
                state = value
                    .as_str()
                    .and_then(|v| reg.with_property(state, property, v))
                    .ok_or_else(|| format!("{name}: нет свойства {property}={value:?}"))?;
            }
        }
        Ok(state)
    }

    pub fn encode(&self, stored: &StoredChunk, time: i64) -> Tag {
        let chunk = &stored.chunk;
        let min_section = self.min_y >> 4;
        let status = match (&stored.light, stored.decorated) {
            (Some(_), _) => "minecraft:full",
            (None, true) => "minecraft:features",
            (None, false) => "minecraft:carvers",
        };
        // Свет есть на секцию ниже и выше мира, блоки и биомы только внутри него.
        let mut sections = Vec::new();
        for i in 0..self.sections() + 2 {
            let mut section = vec![("Y", Tag::Byte((min_section - 1 + i as i32) as i8))];
            if let Some(s) = i.checked_sub(1).filter(|&s| s < self.sections()) {
                let states = match chunk.blocks.uniform(s) {
                    Some(state) => single(self.state_tag(state)),
                    None => paletted(chunk.blocks.page(s), 4, |state| self.state_tag(state)),
                };
                section.push(("block_states", states));
                let biomes = &chunk.biomes[s * 64..(s + 1) * 64];
                section.push(("biomes", paletted(biomes, 0, |b| Tag::String(full_id(b)))));
            }
            if let Some(light) = &stored.light {
                section.push(("BlockLight", nibbles(light.block.page(i))));
                if self.sky {
                    section.push(("SkyLight", nibbles(light.sky.page(i))));
                }
            }
            if section.len() > 1 {
                sections.push(compound(section));
            }
        }
        let heightmaps = SAVED_MAPS
            .map(|(name, map)| {
                let heights = chunk.packed_heights(map, &self.data, self.min_y);
                let longs = pack(
                    heights.into_iter().map(u64::from),
                    bits_for(self.height + 1),
                );
                (name, Tag::LongArray(longs))
            })
            .into();
        let post_process = chunk
            .post_process
            .iter()
            .map(|s| Tag::List(s.iter().map(|&p| Tag::Short(p as i16)).collect()))
            .collect();
        let mut out = vec![
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("xPos", Tag::Int(chunk.x)),
            ("yPos", Tag::Int(min_section)),
            ("zPos", Tag::Int(chunk.z)),
            ("LastUpdate", Tag::Long(time)),
            ("InhabitedTime", Tag::Long(0)),
            ("Status", text(status)),
            ("sections", Tag::List(sections)),
            ("block_entities", Tag::List(self.block_entity_tags(chunk))),
            (
                "block_ticks",
                Tag::List(tick_tags(&chunk.block_ticks, |block| {
                    &self.data.reg.block(block).name
                })),
            ),
            (
                "fluid_ticks",
                Tag::List(tick_tags(&chunk.fluid_ticks, fluid::name)),
            ),
            ("PostProcessing", Tag::List(post_process)),
            ("Heightmaps", compound(heightmaps)),
            (
                "structures",
                compound(vec![
                    ("starts", compound(Vec::new())),
                    ("References", compound(Vec::new())),
                ]),
            ),
        ];
        if !chunk.spawned.is_empty() {
            out.push(("entities", Tag::List(chunk.spawned.clone())));
        }
        if stored.light.is_some() {
            out.push(("isLightOn", Tag::Byte(1)));
        } else {
            let raw = chunk
                .saved_heights()
                .iter()
                .flatten()
                .flat_map(|h| h.to_be_bytes())
                .collect();
            out.push((HEIGHTS_TAG, Tag::ByteArray(raw)));
        }
        compound(out)
    }

    fn block_entity_tags(&self, chunk: &ChunkData) -> Vec<Tag> {
        let mut out = Vec::new();
        for i in chunk.entity_cells() {
            let block = self.data.reg.block_index_of(chunk.blocks[i]);
            let Some(kind) = self.block_entities.get(&block) else {
                continue;
            };
            let pos = (
                chunk.x * 16 + (i & 15) as i32,
                self.min_y + (i >> 8) as i32,
                chunk.z * 16 + ((i >> 4) & 15) as i32,
            );
            let mut fields = match chunk.block_entity_nbt.get(&pos).map(|t| &**t) {
                Some(Tag::Compound(fields)) => fields.clone(),
                _ => Vec::new(),
            };
            let mut set = |name: &str, value: Tag| {
                fields.retain(|(n, _)| n != name);
                fields.push((name.to_string(), value));
            };
            set("id", text(kind));
            set("x", Tag::Int(pos.0));
            set("y", Tag::Int(pos.1));
            set("z", Tag::Int(pos.2));
            set("keepPacked", Tag::Byte(0));
            if let Some((table, seed)) = chunk.loot.get(&pos) {
                set("LootTable", text(table));
                set("LootTableSeed", Tag::Long(*seed));
            }
            out.push(Tag::Compound(fields));
        }
        out
    }

    /// Чанк из NBT. `None`, если у него еще нет блоков (стадии до карверов).
    pub fn decode(&self, tag: &Tag) -> Result<Option<StoredChunk>> {
        let version = int(tag, "DataVersion")?;
        if version != DATA_VERSION {
            return Err(format!(
                "чанк версии данных {version}, поддерживается {DATA_VERSION}"
            ));
        }
        let status = string(tag, "Status")?.trim_start_matches("minecraft:");
        let (decorated, full) = match status {
            "full" => (true, true),
            "features" | "initialize_light" | "light" | "spawn" => (true, false),
            "carvers" => (false, false),
            _ => return Ok(None),
        };
        let (x, z) = (int(tag, "xPos")?, int(tag, "zPos")?);
        let min_section = self.min_y >> 4;

        let mut blocks: Paged<StateId> = Paged::filled(self.sections(), self.data.air);
        let plains = *self
            .biomes
            .get("minecraft:plains")
            .ok_or("нет биома plains")?;
        let mut biomes = vec![plains; self.sections() * 64];
        let mut lit: Vec<Option<&Tag>> = vec![None; self.sections() + 2];
        for section in list(tag, "sections") {
            let y = int(section, "Y")?;
            if let Some(slot) = usize::try_from(y - min_section + 1)
                .ok()
                .and_then(|i| lit.get_mut(i))
            {
                *slot = Some(section);
            }
            let Some(s) = usize::try_from(y - min_section)
                .ok()
                .filter(|&s| s < self.sections())
            else {
                continue;
            };
            if let Some(states) = section.get("block_states") {
                match only_entry(states) {
                    Some(entry) => blocks.fill_page(s, self.state_of(entry)?),
                    None => unpaletted(states, 4, blocks.page_mut(s), |t| self.state_of(t))?,
                }
            }
            if let Some(names) = section.get("biomes") {
                let out = &mut biomes[s * 64..(s + 1) * 64];
                unpaletted(names, 0, out, |t| {
                    let name = t.as_str().ok_or("биом не строка")?;
                    let known = self.biomes.get(name).copied();
                    known.ok_or_else(|| format!("неизвестный биом {name}"))
                })?;
            }
        }

        let light = if full && int(tag, "isLightOn").unwrap_or(0) != 0 {
            Some(read_light(&lit, self.sky)?)
        } else {
            None
        };

        // карты высот читаются ниже, а чего нет в файле, посчитается при обращении
        let mut chunk = ChunkData::from_paged(x, z, blocks, &self.data);
        chunk.biomes = Arc::new(biomes);
        self.read_heights(tag, &mut chunk)?;
        for (section, offsets) in chunk
            .post_process
            .iter_mut()
            .zip(list(tag, "PostProcessing"))
        {
            let offsets = offsets.as_list().unwrap_or_default();
            *section = offsets
                .iter()
                .filter_map(Tag::as_int)
                .map(|p| p as u16)
                .collect();
        }
        let inside = |px: i32, pz: i32| px >> 4 == x && pz >> 4 == z;
        for tick in list(tag, "block_ticks") {
            if let Some(tick) = read_tick(tick, |name| self.data.reg.block_index(name))?
                .filter(|t| inside(t.pos.0, t.pos.2))
            {
                chunk.save_tick(tick);
            }
        }
        for tick in list(tag, "fluid_ticks") {
            if let Some(tick) =
                read_tick(tick, fluid::from_name)?.filter(|t| inside(t.pos.0, t.pos.2))
            {
                chunk.save_fluid_tick(tick);
            }
        }
        chunk.spawned = list(tag, "entities").to_vec();
        for entity in list(tag, "block_entities") {
            let pos = (int(entity, "x")?, int(entity, "y")?, int(entity, "z")?);
            let Tag::Compound(fields) = entity else {
                continue;
            };
            if !inside(pos.0, pos.2) {
                continue;
            }
            if let Some(table) = entity.get("LootTable").and_then(Tag::as_str) {
                let seed = entity.get("LootTableSeed").and_then(Tag::as_long);
                chunk
                    .loot
                    .insert(pos, (table.to_string(), seed.unwrap_or(0)));
            }
            let rest: Vec<_> = fields
                .iter()
                .filter(|(name, _)| {
                    !matches!(
                        name.as_str(),
                        "id" | "x" | "y" | "z" | "keepPacked" | "LootTable" | "LootTableSeed"
                    )
                })
                .cloned()
                .collect();
            if !rest.is_empty() {
                chunk
                    .block_entity_nbt
                    .insert(pos, Arc::new(Tag::Compound(rest)));
            }
        }
        Ok(Some(StoredChunk {
            chunk,
            decorated,
            light,
        }))
    }

    fn read_heights(&self, tag: &Tag, chunk: &mut ChunkData) -> Result<()> {
        if let Some(Tag::ByteArray(raw)) = tag.get(HEIGHTS_TAG) {
            let mut heights = *chunk.saved_heights();
            if raw.len() != size_of_val(&heights) {
                return Err(format!("{HEIGHTS_TAG}: неверная длина"));
            }
            let pairs = raw.as_chunks::<2>().0;
            for (h, &pair) in heights.iter_mut().flatten().zip(pairs) {
                *h = i16::from_be_bytes(pair);
            }
            chunk.restore_heights(heights);
            return Ok(());
        }
        let Some(saved) = tag.get("Heightmaps") else {
            return Ok(());
        };
        for (name, map) in SAVED_MAPS {
            if let Some(Tag::LongArray(longs)) = saved.get(name) {
                let mut heights = [0u16; 256];
                let values = unpack(longs, bits_for(self.height + 1), 256)?;
                for (h, v) in heights.iter_mut().zip(values) {
                    *h = v.min(self.height as u64) as u16;
                }
                chunk.set_packed_heights(map, &heights, self.min_y);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_like_vanilla() {
        // Пять бит: по 12 чисел в слове, старшие 4 бита не заняты.
        let values: Vec<u64> = (0..30).collect();
        let longs = pack(values.iter().copied(), 5);
        assert_eq!(longs.len(), 3);
        assert_eq!(longs[1] & 31, 12);
        assert_eq!(unpack(&longs, 5, 30).unwrap().collect::<Vec<_>>(), values);
        assert!(unpack(&longs[..2], 5, 30).is_err());
        assert_eq!([1, 2, 16, 17, 385].map(bits_for), [0, 1, 4, 5, 9]);
    }

    #[test]
    fn missing_sky_above_the_highest_saved_is_full() {
        let section = compound(vec![("SkyLight", Tag::ByteArray(vec![0x21; 2048]))]);
        let light = read_light(&[None, Some(&section), None], true).unwrap();
        assert_eq!(light.sky[0], 0);
        assert_eq!(&light.sky.page(1)[..2], &[1, 2]);
        assert_eq!(light.sky[2 * 4096], 15);
        assert!(light.block.iter().all(|&v| v == 0));
    }
}
