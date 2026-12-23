//! Готовый чанк в пакет клиенту.

use std::sync::OnceLock;

use column_protocol::chunk::{Container, Light, pack, paletted};
use column_protocol::clientbound::play::{BlockEntity, level_chunk_with_light};
use column_protocol::frame;
use column_protocol::wire::Writer;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, Heightmap, flag};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::service::FullChunk;

use crate::Result;
use crate::campfire;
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
    state_count: usize,
    /// Тип блок-сущности по номеру блока.
    block_entities: FxHashMap<u32, i32>,
    /// Номера блоков-костров: их данные клиенту нужны, еду на огне видно.
    campfires: Vec<u32>,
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
        }
        Ok(Self {
            biomes,
            state_count: world.blocks.reg.state_count(),
            block_entities,
            campfires,
        })
    }

    /// Номер типа блок-сущности у этого состояния.
    pub fn block_entity_kind(&self, blocks: &BlockData, state: u16) -> Option<i32> {
        let block = blocks.reg.block_index_of(state);
        self.block_entities.get(&block).copied()
    }

    /// Пакет чанка без кадра.
    pub fn encode(&self, blocks: &BlockData, dimension: &Dimension, full: &FullChunk) -> Vec<u8> {
        let chunk = &full.chunk;
        let biome_count = self.biomes.len();
        let mut sections = Writer::new();
        let mut block_entities = Vec::new();
        let mut states = [0u32; 4096];
        for (s, section) in chunk.blocks.as_chunks::<4096>().0.iter().enumerate() {
            let (mut non_air, mut fluid) = (0i16, 0i16);
            for (i, (&state, out)) in section.iter().zip(&mut states).enumerate() {
                *out = u32::from(state);
                let flags = blocks.flags(state);
                non_air += i16::from(flags & flag::AIR == 0);
                fluid += i16::from(flags & flag::FLUID != 0);
                if flags & flag::BLOCK_ENTITY != 0 {
                    let block = blocks.reg.block_index_of(state);
                    let Some(&kind) = self.block_entities.get(&block) else {
                        continue;
                    };
                    let (x, z) = ((i & 15) as u8, ((i >> 4) & 15) as u8);
                    let y = dimension.vert.min_y + (s * 16 + (i >> 8)) as i32;
                    let data = self.campfires.contains(&block).then(|| {
                        let pos = (
                            full.pos.0 * 16 + i32::from(x),
                            y,
                            full.pos.1 * 16 + i32::from(z),
                        );
                        campfire::shown(chunk.block_entity_nbt.get(&pos).map(|n| &**n))
                    });
                    block_entities.push(BlockEntity {
                        x,
                        z,
                        y: y as i16,
                        kind,
                        data,
                    });
                }
            }
            sections.i16(non_air);
            sections.i16(fluid);
            let global = self.state_count;
            paletted(&states, Container::Blocks { global }, &mut sections);
            let biomes: Vec<u32> = chunk.biomes[s * 64..(s + 1) * 64]
                .iter()
                .map(|&b| self.biomes[b])
                .collect();
            let global = biome_count;
            paletted(&biomes, Container::Biomes { global }, &mut sections);
        }

        let height_bits = usize::BITS - (dimension.vert.height as usize).leading_zeros();
        let heightmaps = HEIGHTMAPS.map(|(id, map)| {
            let heights = chunk.surface_heights(map, blocks);
            (id, pack(heights.iter().map(|&h| u64::from(h)), height_bits))
        });
        let sky: &[u8] = if dimension.sky_light {
            &full.light.sky
        } else {
            &[]
        };
        let light = Light::from_values(sky, &full.light.block);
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
}

impl CachedChunk {
    pub fn new(full: FullChunk, dimension: &'static Dimension) -> Self {
        Self {
            full,
            dimension,
            frame: OnceLock::new(),
        }
    }

    /// Ждет ли чанк постобработки генерации.
    pub fn marked(&self) -> bool {
        self.full
            .chunk
            .post_process
            .iter()
            .any(|list| !list.is_empty())
    }

    /// Кадр пакета чанка; `threshold` одинаков для всех соединений.
    pub fn frame(&self, encoder: &ChunkEncoder, blocks: &BlockData, threshold: usize) -> &[u8] {
        self.frame.get_or_init(|| {
            let packet = encoder.encode(blocks, self.dimension, &self.full);
            frame::encode(&packet, Some(threshold))
        })
    }
}
