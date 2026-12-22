//! Точка появления нового мира (`MinecraftServer.setInitialSpawn`): от лучшего по климату
//! места по спирали чанков до первого, где есть твердая сухая опора.

use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, ChunkData, Heightmap, flag};
use column_worldgen::service::{ChunkPos, ChunkService, FullChunk};

use crate::Shared;
use crate::placement::Pos;

/// Сторона квадрата чанков, который обходит спираль.
const SIDE: i32 = 11;

pub(super) fn initial(shared: &Shared, service: &ChunkService) -> Pos {
    let (x, z) = shared.world.spawn_search();
    let start = (x >> 4, z >> 4);
    let (mut offset, mut step) = ((0i32, 0i32), (0, -1));
    for _ in 0..SIDE * SIDE {
        let chunk = (start.0 + offset.0, start.1 + offset.1);
        let chunk = generated(service, chunk);
        if let Some(found) = in_chunk(&shared.world.blocks, &chunk.chunk) {
            return found;
        }
        let (x, z) = offset;
        if x == z || (x < 0 && x == -z) || (x > 0 && x == 1 - z) {
            step = (-step.1, step.0);
        }
        offset = (x + step.0, z + step.1);
    }
    // ничего годного: середина начального чанка на высоте 64
    ((start.0 << 4) + 8, 64, (start.1 << 4) + 8)
}

fn generated(service: &ChunkService, pos: ChunkPos) -> FullChunk {
    service.request(&[pos]);
    let chunk = loop {
        if let Some(found) = service.wait().into_iter().find(|c| c.pos == pos) {
            break found;
        }
    };
    service.release(&[pos]);
    chunk
}

/// `PlayerSpawnFinder.getSpawnPosInChunk`: первая по `x`, затем `z` колонка с опорой.
fn in_chunk(data: &BlockData, chunk: &ChunkData) -> Option<Pos> {
    let heights = [
        Heightmap::MotionBlocking,
        Heightmap::WorldSurface,
        Heightmap::OceanFloor,
    ];
    let [motion, surface, floor] = heights.map(|map| chunk.surface_heights(map, data));
    let layers = chunk.blocks.len() >> 8;
    for x in 0..16 {
        for z in 0..16 {
            let column = z << 4 | x;
            let top = motion[column];
            // колонка пустая или над дном стоит вода
            if top == 0 || (surface[column] <= top && surface[column] > floor[column]) {
                continue;
            }
            for y in (0..layers.min(usize::from(top) + 1)).rev() {
                let state = chunk.blocks[y << 8 | column];
                if data.has(state, flag::FLUID) {
                    break;
                }
                if data.has(state, flag::COLLISION_FULL_UP) {
                    let at = (chunk.x * 16 + x as i32, chunk.z * 16 + z as i32);
                    let min_y = Dimension::OVERWORLD.vert.min_y;
                    return Some((at.0, min_y + y as i32 + 1, at.1));
                }
            }
        }
    }
    None
}
