//! Общие помощники интеграционных тестов генерации.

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
