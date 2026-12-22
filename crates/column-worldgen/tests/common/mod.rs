//! Общие помощники интеграционных тестов генерации.

#![allow(dead_code)]

use column_worldgen::features::level::{BlockData, ChunkData};
use column_worldgen::fluid;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::random::java_string_hash;

/// Хеш каждой секции 16x16x16 по именам блоков (как `hashSections` в оракуле).
pub fn section_hashes(world: &WorldNoise, blocks: &[u16]) -> Vec<i64> {
    let mut names = vec![0i64; world.states.len()];
    for &b in blocks {
        if names[b as usize] == 0 {
            names[b as usize] = java_string_hash(world.states.name_or_empty(b)) as i64;
        }
    }
    let mut out = vec![0i64; blocks.len() >> 12];
    for (idx, &b) in blocks.iter().enumerate() {
        let term = names[b as usize]
            .wrapping_mul(((idx & 0xFFF) as i64) * 2 + 1)
            .wrapping_mul(0x9E3779B97F4A7C15u64 as i64);
        out[idx >> 12] = out[idx >> 12].wrapping_add(term);
    }
    out
}

/// Хеши отметок постобработки, тиков блоков и тиков жидкостей чанка с учетом порядка.
fn chunk_meta(data: &BlockData, chunk: &ChunkData) -> [i64; 3] {
    let mix = |h: i64, v: i64| h.wrapping_mul(1_000_003).wrapping_add(v);
    let mut marks = 0;
    for (section, list) in chunk.post_process.iter().enumerate() {
        for &packed in list {
            marks = mix(marks, ((section as i64) << 16 | i64::from(packed)) + 1);
        }
    }
    let tick = |(x, y, z): (i32, i32, i32), name: &str| {
        let pos = mix(mix(i64::from(x), i64::from(y)), i64::from(z));
        mix(pos, i64::from(java_string_hash(name)))
    };
    let blocks = chunk
        .block_ticks
        .iter()
        .fold(0, |h, t| mix(h, tick(t.pos, &data.reg.block(t.block).name)));
    let fluids = chunk
        .fluid_ticks
        .iter()
        .fold(0, |h, t| mix(h, tick(t.pos, fluid::name(t.block))));
    [marks, blocks, fluids]
}

/// То же для 3x3 чанков в порядке оракула (`metaHashes`): отметки девяти, потом тики.
pub fn meta_hashes(data: &BlockData, chunks: &[ChunkData]) -> Vec<i64> {
    let all: Vec<[i64; 3]> = chunks.iter().map(|c| chunk_meta(data, c)).collect();
    (0..3).flat_map(|k| all.iter().map(move |h| h[k])).collect()
}
