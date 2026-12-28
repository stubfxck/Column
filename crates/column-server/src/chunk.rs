//! Готовый чанк в пакет клиенту.

use std::sync::OnceLock;

use column_protocol::chunk::{Container, Light, pack, paletted, paletted_single};
use column_protocol::clientbound::play::{BlockEntity, level_chunk_with_light};
use column_protocol::frame;
use column_protocol::wire::Writer;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, Heightmap};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use column_worldgen::service::FullChunk;

use crate::Result;
use crate::campfire;
use crate::game::{gateway, signs, spawners, trial_spawners, vaults};
use crate::registries::Registries;
use crate::world::World;

/// Типы карт высот, которые получает клиент, с их номерами в протоколе.
const HEIGHTMAPS: [(i32, Heightmap); 3] = [
    (1, Heightmap::WorldSurface),
    (4, Heightmap::MotionBlocking),
    (5, Heightmap::MotionBlockingNoLeaves),
];

/// Таблицы для кодирования чанков.
pub struct ChunkEncoder {
    biomes: FxHashMap<String, u32>,
    /// Имена биомов в том виде, в каком они лежат в чанках.
    biome_names: Vec<&'static str>,
    state_count: usize,
    /// Тип блок-сущности по номеру блока.
    block_entities: FxHashMap<u32, i32>,
    /// Номера блоков-костров: их данные клиенту нужны, еду на огне видно.
    campfires: Vec<u32>,
    /// Номера блоков-табличек: клиенту нужен их текст.
    signs: Vec<u32>,
    spawners: Vec<u32>,
    /// Хранилище и спавнер испытаний: клиенту видна только часть их данных.
    vault: Option<u32>,
    trial: Option<u32>,
    /// Номер блока врат Края: без их данных клиент рисует луч появления заново.
    gateway: Option<u32>,
    /// Прочие блоки, часть данных которых рисует клиент: номер и эти поля.
    drawn: Vec<(u32, &'static [&'static str])>,
}

impl ChunkEncoder {
    pub fn new(world: &World, registries: &Registries) -> Result<Self> {
        // В чанке биомы названы без пространства имен.
        let biomes: FxHashMap<String, u32> = registries
            .entries("worldgen/biome")
            .map(|(name, id)| (name.trim_start_matches("minecraft:").to_string(), id as u32))
            .collect();
        for dimension in Dimension::ALL {
            for &(_, name) in world.generation(dimension).biomes.list().values() {
                if !biomes.contains_key(name) {
                    return Err(format!("в реестре биомов нет {name}"));
                }
            }
        }
        let mut block_entities = FxHashMap::default();
        let mut campfires = Vec::new();
        let mut signs = Vec::new();
        let mut spawners = Vec::new();
        let mut gateway = None;
        let mut vault = None;
        let mut trial = None;
        let mut drawn = Vec::new();
        for line in world.data.derived("block_entities")?.lines() {
            let (name, kind) = line
                .split_once(' ')
                .ok_or_else(|| format!("block_entities.txt: {line}"))?;
            let block = world
                .blocks
                .reg
                .block_index(name)
                .ok_or_else(|| format!("block_entities.txt: нет блока {name}"))?;
            let kind = kind
                .parse()
                .map_err(|_| format!("block_entities.txt: {line}"))?;
            block_entities.insert(block, kind);
            if matches!(name, "minecraft:campfire" | "minecraft:soul_campfire") {
                campfires.push(block);
            }
            if name.ends_with("_sign") {
                signs.push(block);
            }
            if name == "minecraft:spawner" {
                spawners.push(block);
            }
            if name == "minecraft:end_gateway" {
                gateway = Some(block);
            }
            if name == "minecraft:vault" {
                vault = Some(block);
            }
            if name == "minecraft:trial_spawner" {
                trial = Some(block);
            }
            let fields: &[&str] = if name.ends_with("_banner") {
                &["patterns", "CustomName"]
            } else if name.ends_with("_skull")
                || name.ends_with("_head") && name != "minecraft:piston_head"
            {
                &["profile", "note_block_sound", "custom_name"]
            } else if name == "minecraft:decorated_pot" {
                &["sherds"]
            } else {
                &[]
            };
            if !fields.is_empty() {
                drawn.push((block, fields));
            }
        }
        Ok(Self {
            biome_names: biomes
                .keys()
                // чанки держат имя без счетчика ссылок, реестр за жизнь процесса один
                .map(|name| &*Box::leak(name.clone().into_boxed_str()))
                .collect(),
            biomes,
            state_count: world.blocks.reg.state_count(),
            block_entities,
            campfires,
            signs,
            spawners,
            vault,
            trial,
            gateway,
            drawn,
        })
    }

    /// Что из данных блок-сущности получает клиент.
    pub fn shown(&self, block: u32, nbt: Option<&Tag>) -> Option<Tag> {
        if self.campfires.contains(&block) {
            Some(campfire::shown(nbt))
        } else if self.signs.contains(&block) {
            Some(signs::shown(nbt))
        } else if self.spawners.contains(&block) {
            Some(spawners::shown(nbt))
        } else if Some(block) == self.trial {
            Some(trial_spawners::shown(nbt))
        } else if Some(block) == self.vault {
            Some(vaults::shown(nbt))
        } else if Some(block) == self.gateway {
            Some(gateway::shown(nbt))
        } else {
            self.drawn(block, nbt)
        }
    }

    /// Имя биома, какое хранится в чанках: без пространства.
    pub fn biome_name(&self, name: &str) -> Option<&'static str> {
        let name = name.trim_start_matches("minecraft:");
        self.biome_names.iter().copied().find(|&n| n == name)
    }

    /// Контейнеры биомов всех секций чанка, как в пакете чанка.
    pub fn biome_data(&self, biomes: &[&'static str]) -> Vec<u8> {
        let mut out = Writer::new();
        for section in biomes.chunks(64) {
            self.write_biomes(section, &mut out);
        }
        out.into_vec()
    }

    fn write_biomes(&self, section: &[&'static str], out: &mut Writer) {
        let ids: Vec<u32> = section.iter().map(|&b| self.biomes[b]).collect();
        let global = self.biomes.len();
        paletted(&ids, Container::Biomes { global }, out);
    }

    /// Что из данных знамени, головы или горшка видит клиент (`getUpdateTag`).
    pub fn drawn(&self, block: u32, nbt: Option<&Tag>) -> Option<Tag> {
        let (_, fields) = self.drawn.iter().find(|entry| entry.0 == block)?;
        let Some(Tag::Compound(all)) = nbt else {
            return None;
        };
        let kept = all.iter().filter(|f| fields.contains(&f.0.as_str()));
        let kept: Vec<_> = kept.cloned().collect();
        (!kept.is_empty()).then_some(Tag::Compound(kept))
    }

    /// Номер типа блок-сущности у этого состояния.
    pub fn block_entity_kind(&self, blocks: &BlockData, state: u16) -> Option<i32> {
        let block = blocks.reg.block_index_of(state);
        self.block_entities.get(&block).copied()
    }

    /// Пакет чанка без кадра.
    pub fn encode(&self, blocks: &BlockData, dimension: &Dimension, full: &FullChunk) -> Vec<u8> {
        let chunk = &full.chunk;
        let mut sections = Writer::new();
        let mut block_entities = Vec::new();
        for cell in chunk.entity_cells() {
            let block = blocks.reg.block_index_of(chunk.blocks[cell]);
            let Some(&kind) = self.block_entities.get(&block) else {
                continue;
            };
            let (x, z) = ((cell & 15) as u8, ((cell >> 4) & 15) as u8);
            let y = dimension.vert.min_y + (cell >> 8) as i32;
            let pos = (
                full.pos.0 * 16 + i32::from(x),
                y,
                full.pos.1 * 16 + i32::from(z),
            );
            let data = self.shown(block, chunk.block_entity_nbt.get(&pos).map(|n| &**n));
            block_entities.push(BlockEntity {
                x,
                z,
                y: y as i16,
                kind,
                data,
            });
        }
        let mut states = [0u32; 4096];
        for s in 0..chunk.blocks.len() / 4096 {
            let (non_air, fluid) = chunk.section_counts(s);
            sections.i16(non_air as i16);
            sections.i16(fluid as i16);
            let global = self.state_count;
            match chunk.blocks.uniform(s) {
                Some(state) => paletted_single(u32::from(state), &mut sections),
                None => {
                    for (out, &state) in states.iter_mut().zip(chunk.blocks.page(s)) {
                        *out = u32::from(state);
                    }
                    paletted(&states, Container::Blocks { global }, &mut sections);
                }
            }
            self.write_biomes(&chunk.biomes[s * 64..(s + 1) * 64], &mut sections);
        }

        let height_bits = usize::BITS - (dimension.vert.height as usize).leading_zeros();
        let heightmaps = HEIGHTMAPS.map(|(id, map)| {
            let heights = chunk.surface_heights(map, blocks);
            (id, pack(heights.iter().map(|&h| u64::from(h)), height_bits))
        });
        let sky = dimension.sky_light.then(|| full.light.sky.pages());
        let light = Light::from_values(sky.into_iter().flatten(), full.light.block.pages());
        level_chunk_with_light(
            full.pos.0,
            full.pos.1,
            &heightmaps,
            &sections.into_vec(),
            &block_entities,
            &light,
        )
    }
}

/// Чанк в памяти сервера: кадр кодируется один раз тем потоком, которому первому понадобился.
pub struct CachedChunk {
    pub full: FullChunk,
    dimension: &'static Dimension,
    frame: OnceLock<Vec<u8>>,
    /// Ответ [`Self::marked`], посчитанный при снимке: его спрашивают на каждый тик блока.
    marked: bool,
}

impl CachedChunk {
    pub fn new(full: FullChunk, dimension: &'static Dimension) -> Self {
        let marked = full.chunk.post_process.iter().any(|list| !list.is_empty());
        Self {
            full,
            dimension,
            frame: OnceLock::new(),
            marked,
        }
    }

    /// Ждет ли чанк постобработки генерации.
    pub fn marked(&self) -> bool {
        self.marked
    }

    /// Кадр пакета чанка; `threshold` одинаков для всех соединений.
    pub fn frame(&self, encoder: &ChunkEncoder, blocks: &BlockData, threshold: usize) -> &[u8] {
        self.frame.get_or_init(|| {
            let packet = encoder.encode(blocks, self.dimension, &self.full);
            frame::encode(&packet, Some(threshold))
        })
    }
}
