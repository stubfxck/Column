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
//!
//! После изменения блоков свет готовых чанков не считается заново, а обновляется ([`update`]).

use std::sync::Arc;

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

    /// `getLightDampening` состояния.
    #[inline]
    pub fn dampening(&self, s: StateId) -> u8 {
        self.damp[s as usize]
    }

    /// `LightEngine.getLightDampeningInto` из `below` вверх в `above`.
    pub fn dampening_up(&self, below: StateId, above: StateId) -> u8 {
        if self.occludes(below, above, 1) {
            16
        } else {
            self.damp[above as usize]
        }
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

impl ChunkLight {
    /// Небесный и блочный свет клетки: `y` от низа мира, `x` и `z` мировые. `None` вне колонки.
    pub fn at(&self, y: i32, x: i32, z: i32) -> Option<(u8, u8)> {
        let below = usize::try_from(y + 16).ok()?;
        let at = (below << 8) | (((z & 15) << 4) | (x & 15)) as usize;
        Some((*self.sky.get(at)?, *self.block.get(at)?))
    }
}

const W: usize = 48;

/// Блоки области 3x3, собранные в одну плотную сетку 48x48 по горизонтали и `height + 32` по высоте
/// (секции под миром и над ним воздушные). Собирать можно под замком: это только копирование.
pub struct Region {
    state: Vec<StateId>,
    ry: usize,
    /// Первая строка, начиная с которой во всей области только воздух.
    top: usize,
    /// Есть ли в измерении небесный свет.
    pub sky: bool,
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
        Self {
            state,
            ry,
            top,
            sky: true,
        }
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
    if region.sky {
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

// Обновление после изменения блоков.

/// Свет и блоки области 3x3 готовых чанков (`[dz * 3 + dx]`).
pub struct Window<'a> {
    pub blocks: [&'a [StateId]; 9],
    pub light: [Arc<ChunkLight>; 9],
    /// Есть ли в измерении небесный свет.
    pub sky: bool,
}

/// Изменившиеся световые секции чанка: бит `i` это секция `i` (0 лежит под миром).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sections {
    pub sky: u64,
    pub block: u64,
}

impl Sections {
    pub fn is_empty(self) -> bool {
        self.sky == 0 && self.block == 0
    }
}

/// Изменение блока в окне: `x`, `z` в окне 0..48, `y` от низа мира; `old` это прежнее состояние.
#[derive(Debug, Clone, Copy)]
pub struct Change {
    pub x: usize,
    pub y: usize,
    pub z: usize,
    pub old: StateId,
}

/// Пересчитывает свет окна после изменения блоков (в окне они уже новые). Изменения должны лежать
/// не дальше блока от центрального чанка: тогда все задетые клетки и их соседи внутри окна, и
/// результат тот же, что у расчета заново. Возвращает изменившиеся секции по чанкам.
///
/// Как и в ванили, сначала гаснет все, что могло получать свет через измененные клетки, затем свет
/// заново расходится от уцелевших соседей и источников.
pub fn update(data: &BlockData, window: &mut Window, changes: &[Change]) -> [Sections; 9] {
    let before = window.light.clone();
    let height = window.blocks[0].len() / 256;
    let has_sky = window.sky;
    let mut relight = Relight {
        tables: data.light(),
        air: data.air,
        height,
        ry: height + 32,
        window,
        sky: false,
        lowest: vec![UNKNOWN; W * W],
        touched: [Sections::default(); 9],
    };
    relight.block_light(changes);
    if has_sky {
        relight.sky = true;
        relight.sky_light(changes);
    }
    let touched = relight.touched;
    std::array::from_fn(|c| {
        let (old, new) = (&before[c], &window.light[c]);
        let differing = |mask: u64, old: &[u8], new: &[u8]| {
            (0..64)
                .filter(|s| mask >> s & 1 == 1)
                .filter(|&s| old[s * 4096..(s + 1) * 4096] != new[s * 4096..(s + 1) * 4096])
                .fold(0u64, |m, s| m | 1 << s)
        };
        Sections {
            sky: differing(touched[c].sky, &old.sky, &new.sky),
            block: differing(touched[c].block, &old.block, &new.block),
        }
    })
}

const UNKNOWN: u16 = u16::MAX;

/// Клетка окна `(y * W + z) * W + x`, `y` от низа нижней световой секции.
struct Relight<'w, 'a> {
    tables: &'w LightTables,
    air: StateId,
    height: usize,
    ry: usize,
    window: &'w mut Window<'a>,
    /// Какой свет сейчас считается.
    sky: bool,
    /// Нижняя клетка колонки, с которой небо светит без затухания; считается по требованию.
    lowest: Vec<u16>,
    touched: [Sections; 9],
}

/// Чанк окна и место клетки в его массивах света.
fn locate(cell: usize) -> (usize, usize) {
    let (x, z, y) = (cell % W, cell / W % W, cell / (W * W));
    ((z / 16) * 3 + x / 16, (y << 8) | ((z % 16) << 4) | (x % 16))
}

fn index(x: usize, y: usize, z: usize) -> usize {
    (y * W + z) * W + x
}

impl Relight<'_, '_> {
    fn state(&self, cell: usize) -> StateId {
        let y = cell / (W * W);
        if y < 16 || y >= 16 + self.height {
            return self.air;
        }
        let (chunk, local) = locate(cell);
        self.window.blocks[chunk][local - 16 * 256]
    }

    fn level(&self, cell: usize) -> u8 {
        let (chunk, local) = locate(cell);
        let light = &self.window.light[chunk];
        if self.sky {
            light.sky[local]
        } else {
            light.block[local]
        }
    }

    fn set_level(&mut self, cell: usize, value: u8) {
        let (chunk, local) = locate(cell);
        if self.level(cell) == value {
            return;
        }
        let light = Arc::make_mut(&mut self.window.light[chunk]);
        if self.sky {
            light.sky[local] = value;
            self.touched[chunk].sky |= 1 << (local >> 12);
        } else {
            light.block[local] = value;
            self.touched[chunk].block |= 1 << (local >> 12);
        }
    }

    fn neighbours(&self, cell: usize) -> impl Iterator<Item = (usize, usize)> + use<> {
        let ry = self.ry as i32;
        let (x, z, y) = (
            (cell % W) as i32,
            (cell / W % W) as i32,
            (cell / (W * W)) as i32,
        );
        let side = W as i32;
        STEPS
            .iter()
            .enumerate()
            .filter_map(move |(dir, &(dx, dy, dz))| {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                (nx >= 0 && nz >= 0 && ny >= 0 && nx < side && nz < side && ny < ry)
                    .then(|| (dir, index(nx as usize, ny as usize, nz as usize)))
            })
    }

    /// Нижняя клетка неба колонки; `old` подменяет состояния прежними.
    fn scan_lowest(&self, x: usize, z: usize, old: &[Change]) -> u16 {
        let mut above = self.air;
        for y in (0..16 + self.height).rev() {
            let bottom = old
                .iter()
                .find(|c| c.x == x && c.z == z && c.y + 16 == y)
                .map_or_else(|| self.state(index(x, y, z)), |c| c.old);
            if self.tables.edge_occluded(above, bottom) {
                return y as u16 + 1;
            }
            above = bottom;
        }
        0
    }

    fn lowest(&mut self, x: usize, z: usize) -> u16 {
        if self.lowest[z * W + x] == UNKNOWN {
            self.lowest[z * W + x] = self.scan_lowest(x, z, &[]);
        }
        self.lowest[z * W + x]
    }

    /// Свой свет клетки: излучение блока или небо.
    fn source(&mut self, cell: usize) -> u8 {
        if self.sky {
            let (x, z, y) = (cell % W, cell / W % W, cell / (W * W));
            if y >= usize::from(self.lowest(x, z)) {
                15
            } else {
                0
            }
        } else {
            self.tables.emit[self.state(cell) as usize]
        }
    }

    fn block_light(&mut self, changes: &[Change]) {
        let changed: Vec<usize> = changes.iter().map(|c| index(c.x, c.y + 16, c.z)).collect();
        self.settle(&changed, &changed, &[]);
    }

    fn sky_light(&mut self, changes: &[Change]) {
        let changed: Vec<usize> = changes.iter().map(|c| index(c.x, c.y + 16, c.z)).collect();
        let mut dark = changed.clone();
        let mut lit = Vec::new();
        for (i, c) in changes.iter().enumerate() {
            if changes[..i].iter().any(|p| (p.x, p.z) == (c.x, c.z)) {
                continue;
            }
            let was = usize::from(self.scan_lowest(c.x, c.z, changes));
            let now = usize::from(self.lowest(c.x, c.z));
            // Клетки, переставшие быть небом, гаснут; новые клетки неба загораются.
            dark.extend((was..now).map(|y| index(c.x, y, c.z)));
            lit.extend((now..was).map(|y| index(c.x, y, c.z)));
        }
        self.settle(&changed, &dark, &lit);
    }

    /// `changed` клетки с новыми блоками, `dark` клетки, свет которых надо снять, `lit` новые
    /// источники.
    fn settle(&mut self, changed: &[usize], dark: &[usize], lit: &[usize]) {
        let mut queue: Vec<(usize, u8)> = Vec::new();
        for &cell in dark {
            queue.push((cell, self.level(cell)));
            self.set_level(cell, 0);
        }
        let mut front = Vec::new();
        let mut i = 0;
        while i < queue.len() {
            let (cell, level) = queue[i];
            i += 1;
            for (_, next) in self.neighbours(cell) {
                let other = self.level(next);
                if other == 0 {
                    continue;
                }
                if other < level {
                    self.set_level(next, 0);
                    queue.push((next, other));
                } else {
                    front.push(next);
                }
            }
        }
        for cell in queue.iter().map(|&(c, _)| c).chain(lit.iter().copied()) {
            let own = self.source(cell);
            if own > self.level(cell) {
                self.set_level(cell, own);
                front.push(cell);
            }
        }
        for &cell in changed {
            front.extend(self.neighbours(cell).map(|(_, next)| next));
        }
        self.spread(front);
    }

    /// Волна от клеток `front` по уровням от 15 к 2.
    fn spread(&mut self, front: Vec<usize>) {
        let mut buckets: [Vec<usize>; 16] = Default::default();
        for cell in front {
            buckets[usize::from(self.level(cell))].push(cell);
        }
        for level in (2..=15u8).rev() {
            let mut i = 0;
            while i < buckets[usize::from(level)].len() {
                let cell = buckets[usize::from(level)][i];
                i += 1;
                if self.level(cell) != level {
                    continue;
                }
                let from = self.state(cell);
                for (dir, next) in self.neighbours(cell) {
                    let have = i32::from(self.level(next));
                    if i32::from(level) - 1 <= have {
                        continue;
                    }
                    let to = self.state(next);
                    let new = i32::from(level) - self.tables.opacity(to);
                    if new > have && !self.tables.occludes(from, to, dir) {
                        self.set_level(next, new as u8);
                        buckets[new as usize].push(next);
                    }
                }
            }
        }
    }
}
