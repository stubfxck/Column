//! Свет чанка: блочный и небесный (`LightEngine`, `BlockLightEngine`, `SkyLightEngine`).
//!
//! Ванильный движок инкрементальный, а результат у него однозначный: наименьшая неподвижная точка
//! правила "уровень клетки = max(излучение, уровень соседа - непрозрачность клетки)" с запретом
//! прохода через грани, перекрывающие друг друга (`shapeOccludes`). Здесь та же точка считается
//! волной по корзинам уровней: каждая клетка фиксируется один раз. Небесные источники это клетки не
//! ниже `lowestSourceY` своей колонки (`ChunkSkyLightSources`), они держат уровень 15 без затухания.
//!
//! Область расчета: 3x3 чанка вокруг центрального. Свет не уходит дальше 15 клеток, так что
//! центральный чанк зависит только от соседей по кольцу. Результат: 26 световых секций центра
//! (от секции под миром до секции над ним), по клетке на байт, порядок `y, z, x`.

use crate::blocks::StateId;
use crate::features::level::BlockData;

/// Таблицы света по состояниям блоков (из `derived/light_data.txt` и `derived/light_shapes.txt`).
pub struct LightTables {
    /// `getLightDampening`.
    damp: Vec<u8>,
    /// Индекс формы грани окклюзии по направлениям (вниз, вверх, север, юг, запад, восток); -1, если пусто.
    shapes: Vec<[i16; 6]>,
    /// Излучение света (`getLightEmission`) по состояниям.
    emit: Vec<u8>,
    /// Состояние имеет хотя бы одну форму (быстрый путь для остальных).
    has_shape: Vec<bool>,
    /// Уникальные формы граней: 256 клеток 16x16.
    table: Vec<[u64; 4]>,
}

impl LightTables {
    pub fn parse(light_data: &str, light_shapes: &str, flags: &[u64]) -> Result<Self, String> {
        let states = flags.len();
        let mut damp = Vec::with_capacity(states);
        let mut shapes = Vec::with_capacity(states);
        let mut has_shape = Vec::with_capacity(states);
        for line in light_data.lines() {
            let mut it = line.split_whitespace();
            let d: u8 = it
                .next()
                .ok_or("light_data: пустая строка")?
                .parse()
                .map_err(|e| format!("light_data: {e}"))?;
            let mut s = [-1i16; 6];
            for slot in &mut s {
                *slot = it
                    .next()
                    .ok_or("light_data: короткая строка")?
                    .parse()
                    .map_err(|e| format!("light_data: {e}"))?;
            }
            damp.push(d);
            has_shape.push(s.iter().any(|v| *v >= 0));
            shapes.push(s);
        }
        if damp.len() != states {
            return Err(format!(
                "light_data: {} строк, состояний {states}",
                damp.len()
            ));
        }
        let mut table = Vec::new();
        for line in light_shapes.lines().filter(|l| !l.is_empty()) {
            if line.len() != 64 {
                return Err("light_shapes: ожидалось 64 шестнадцатеричных знака".into());
            }
            let mut words = [0u64; 4];
            for (i, w) in words.iter_mut().enumerate() {
                // Старшее слово первым: слово 3, 2, 1, 0.
                *w = u64::from_str_radix(&line[(3 - i) * 16..(4 - i) * 16], 16)
                    .map_err(|e| format!("light_shapes: {e}"))?;
            }
            table.push(words);
        }
        let emit = flags.iter().map(|f| (f >> 16 & 15) as u8).collect();
        Ok(Self {
            damp,
            emit,
            shapes,
            has_shape,
            table,
        })
    }

    #[inline]
    fn opacity(&self, s: StateId) -> i32 {
        i32::from(self.damp[s as usize]).max(1)
    }

    /// `Shapes.faceShapeOccludes(грань from, грань to)` для прохода из `from` в направлении `dir`.
    #[inline]
    fn occludes(&self, from: StateId, to: StateId, dir: usize) -> bool {
        let (f, t) = (from as usize, to as usize);
        if !self.has_shape[f] && !self.has_shape[t] {
            return false;
        }
        let a = self.shapes[f][dir];
        let b = self.shapes[t][dir ^ 1];
        let get = |i: i16| {
            if i < 0 {
                [0u64; 4]
            } else {
                self.table[i as usize]
            }
        };
        let (a, b) = (get(a), get(b));
        (0..4).all(|i| a[i] | b[i] == u64::MAX)
    }

    /// `ChunkSkyLightSources.isEdgeOccluded`.
    #[inline]
    fn edge_occluded(&self, top: StateId, bottom: StateId) -> bool {
        self.damp[bottom as usize] != 0 || self.occludes(top, bottom, 0)
    }
}

/// Соседи по осям в порядке направлений ванили: вниз, вверх, север (z-1), юг (z+1), запад (x-1), восток (x+1).
const STEPS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// Свет центрального чанка.
#[derive(Clone)]
pub struct ChunkLight {
    /// Небесный свет: `[секция * 4096 + y * 256 + z * 16 + x]`, секция 0 лежит под миром.
    pub sky: Vec<u8>,
    /// Блочный свет в том же порядке.
    pub block: Vec<u8>,
}

const W: usize = 48;

/// Блоки области 3x3, собранные в одну плотную сетку 48x48 по горизонтали и `height + 32` по высоте
/// (секции под миром и над ним воздушные). Собирать можно под замком: это только копирование.
pub struct Region {
    state: Vec<StateId>,
    ry: usize,
    /// Первая строка, начиная с которой во всей области только воздух.
    top: usize,
}

impl Region {
    /// `blocks[dz * 3 + dx]`: блоки чанков, порядок `y, z, x`.
    pub fn gather(data: &BlockData, blocks: &[&[u16]], height: i32) -> Self {
        assert_eq!(blocks.len(), 9);
        let h = height as usize;
        let ry = h + 32;
        let idx = |x: usize, y: usize, z: usize| (y * W + z) * W + x;
        let mut state = vec![data.air; W * W * ry];
        for (c, chunk) in blocks.iter().enumerate() {
            let (cx, cz) = (c % 3, c / 3);
            for y in 0..h {
                for z in 0..16 {
                    let src = (y << 8) | (z << 4);
                    let dst = idx(cx * 16, y + 16, cz * 16 + z);
                    state[dst..dst + 16].copy_from_slice(&chunk[src..src + 16]);
                }
            }
        }
        // Верхние секции чаще всего пусты: до них не нужно ни искать излучатели, ни спускаться по колонкам.
        let mut top = 0;
        for chunk in blocks {
            for section in (0..h / 16).rev() {
                if chunk[section * 4096..(section + 1) * 4096]
                    .iter()
                    .any(|&s| s != data.air)
                {
                    top = top.max(16 + (section + 1) * 16);
                    break;
                }
            }
        }
        Self { state, ry, top }
    }
}

/// Считает свет центрального чанка по блокам области 3x3 (`blocks[dz * 3 + dx]`, порядок `y, z, x`).
pub fn light_chunk(data: &BlockData, blocks: &[&[u16]], _min_y: i32, height: i32) -> ChunkLight {
    light_region(data, &Region::gather(data, blocks, height))
}

/// Свет центрального чанка собранной области.
pub fn light_region(data: &BlockData, region: &Region) -> ChunkLight {
    let tables = data.light();
    let air = data.air;
    let ry = region.ry;
    let state = &region.state;
    let top = region.top;
    let idx = |x: usize, y: usize, z: usize| (y * W + z) * W + x;
    let total = W * W * ry;

    let mut block_level = vec![0u8; total];
    let mut sky_level = vec![0u8; total];

    // Блочный свет: излучающие клетки и волна.
    {
        let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); 16];
        for (i, &s) in state[..top * W * W].iter().enumerate() {
            let e = tables.emit[s as usize];
            if e > 0 {
                block_level[i] = e;
                buckets[e as usize].push(i as u32);
            }
        }
        propagate(tables, state, &mut block_level, &mut buckets, ry);
    }

    // Небесный свет: источники по колонкам.
    {
        let mut lowest = vec![i32::MIN; W * W];
        for z in 0..W {
            for x in 0..W {
                let mut above = air;
                let mut found = i32::MIN;
                for y in (0..top).rev() {
                    let bottom = state[idx(x, y, z)];
                    if tables.edge_occluded(above, bottom) {
                        found = y as i32 + 1;
                        break;
                    }
                    above = bottom;
                }
                lowest[z * W + x] = found;
            }
        }
        // Небо: плоскость за плоскостью (память идет по x), источником служит клетка не ниже `lowest` колонки.
        sky_level[top * W * W..].fill(15);
        for y in 0..top {
            let plane = &mut sky_level[y * W * W..(y + 1) * W * W];
            for (cell, &first) in plane.iter_mut().zip(&lowest) {
                *cell = if y as i32 >= first { 15 } else { 0 };
            }
        }
        // Затравка: источник у нижней грани колонки и источники рядом с колонкой, где источников еще нет.
        let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); 16];
        for z in 0..W {
            for x in 0..W {
                let first = lowest[z * W + x];
                let start = if first == i32::MIN {
                    0
                } else {
                    first.max(0) as usize
                };
                let mut hi = 0;
                for (dx, dz) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                    if nx < 0 || nz < 0 || nx >= W as i32 || nz >= W as i32 {
                        continue;
                    }
                    let nf = lowest[nz as usize * W + nx as usize];
                    if nf != i32::MIN {
                        hi = hi.max(nf);
                    }
                }
                let hi = (hi.max(0) as usize).min(ry);
                for y in start..hi {
                    buckets[15].push(idx(x, y, z) as u32);
                }
                if first != i32::MIN && first > 0 && (first as usize) < ry && (first as usize) >= hi
                {
                    buckets[15].push(idx(x, first as usize, z) as u32);
                }
            }
        }
        propagate(tables, state, &mut sky_level, &mut buckets, ry);
    }

    // Выгрузка центрального чанка: секции от -1 до последней над миром.
    let sections = ry / 16;
    let mut sky = vec![0u8; sections * 4096];
    let mut block = vec![0u8; sections * 4096];
    for s in 0..sections {
        for ly in 0..16 {
            let y = s * 16 + ly;
            for z in 0..16 {
                let from = idx(16, y, 16 + z);
                let to = s * 4096 + ly * 256 + z * 16;
                sky[to..to + 16].copy_from_slice(&sky_level[from..from + 16]);
                block[to..to + 16].copy_from_slice(&block_level[from..from + 16]);
            }
        }
    }
    ChunkLight { sky, block }
}

/// Волна света по корзинам уровней от 15 к 1: клетка закрепляется при первом (наибольшем) подходе.
fn propagate(
    tables: &LightTables,
    state: &[StateId],
    level: &mut [u8],
    buckets: &mut [Vec<u32>],
    ry: usize,
) {
    for l in (2..=15).rev() {
        let mut i = 0;
        while i < buckets[l].len() {
            let cell = buckets[l][i] as usize;
            i += 1;
            if level[cell] as usize != l {
                continue;
            }
            let x = (cell % W) as i32;
            let z = ((cell / W) % W) as i32;
            let y = (cell / (W * W)) as i32;
            for (dir, step) in STEPS.iter().enumerate() {
                let (nx, ny, nz) = (x + step.0, y + step.1, z + step.2);
                if nx < 0 || nz < 0 || ny < 0 || nx >= W as i32 || nz >= W as i32 || ny >= ry as i32
                {
                    continue;
                }
                let n = (ny as usize * W + nz as usize) * W + nx as usize;
                if (l as i32 - 1) <= i32::from(level[n]) {
                    continue;
                }
                let to = state[n];
                let new = l as i32 - tables.opacity(to);
                if new > i32::from(level[n]) && !tables.occludes(state[cell], to, dir) {
                    level[n] = new as u8;
                    if new > 1 {
                        buckets[new as usize].push(n as u32);
                    }
                }
            }
        }
        buckets[l].clear();
    }
}
