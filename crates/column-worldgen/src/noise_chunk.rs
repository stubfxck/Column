//! Стадия noise: сетка ячеек, интерполяция, аквиферы, жилы руды (`specs/noise-stage.md`).
//!
//! Это эталонная реализация: она повторяет порядок вычислений ванили, включая
//! способы округления, и служит основой для проверки будущих быстрых вариантов.

use std::sync::Arc;

use serde_json::Value;

use crate::blocks::BlockRegistry;
use crate::data::{DataDir, Result, full_id};
use crate::density::{
    Builder, Cx, Env, Graph, MarkerKind, Node, NodeId, Noises, PointMemo, Router,
};
use crate::jmath::{clamped_map, floor, lerp};
use crate::noise::NormalNoise;
use crate::random::{
    LegacyPositional, LegacyRandom, PositionalRandom, Random, XoroshiroPositional, XoroshiroRandom,
};

pub type BlockId = u16;

/// Состояния блоков, нужные стадиям генерации. Идентификатор это глобальный номер состояния
/// ваниля (воздух 0), имена и свойства берутся из реестра блоков.
#[derive(Debug, Clone)]
pub struct BlockStates {
    reg: Arc<BlockRegistry>,
    pub air: BlockId,
    pub default_block: BlockId,
    pub default_fluid: BlockId,
    pub lava: BlockId,
    pub water: BlockId,
    copper_ore: BlockId,
    raw_copper_block: BlockId,
    granite: BlockId,
    deepslate_iron_ore: BlockId,
    raw_iron_block: BlockId,
    tuff: BlockId,
}

impl BlockStates {
    pub fn new(reg: Arc<BlockRegistry>, default_block: &str, default_fluid: &str) -> Self {
        let intern = |n: &str| -> BlockId {
            reg.parse_state(n)
                .unwrap_or_else(|e| panic!("состояние {n}: {e}"))
        };
        let air = intern("minecraft:air");
        let default_block = intern(default_block);
        let default_fluid = intern(default_fluid);
        let lava = intern("minecraft:lava");
        let water = intern("minecraft:water");
        let copper_ore = intern("minecraft:copper_ore");
        let raw_copper_block = intern("minecraft:raw_copper_block");
        let granite = intern("minecraft:granite");
        let deepslate_iron_ore = intern("minecraft:deepslate_iron_ore");
        let raw_iron_block = intern("minecraft:raw_iron_block");
        let tuff = intern("minecraft:tuff");
        Self {
            reg,
            air,
            default_block,
            default_fluid,
            lava,
            water,
            copper_ore,
            raw_copper_block,
            granite,
            deepslate_iron_ore,
            raw_iron_block,
            tuff,
        }
    }

    /// Реестр блоков и их свойств.
    pub fn registry(&self) -> &BlockRegistry {
        &self.reg
    }

    /// Общий владелец реестра (для долгоживущих структур).
    pub fn registry_arc(&self) -> Arc<BlockRegistry> {
        self.reg.clone()
    }

    /// Число всех состояний блоков.
    pub fn len(&self) -> usize {
        self.reg.state_count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Имя блока состояния (без свойств).
    pub fn name(&self, id: BlockId) -> &str {
        self.reg.name(id)
    }

    /// Состояние по записи `имя` или `имя[свойство=значение,...]`; неизвестная запись вызывает панику:
    /// имена приходят из данных ваниля, ошибка там это ошибка данных.
    pub fn intern(&self, text: &str) -> BlockId {
        self.reg
            .parse_state(text)
            .unwrap_or_else(|e| panic!("состояние {text}: {e}"))
    }

    /// Жидкость ли это состояние (вода или лава).
    pub fn is_fluid(&self, id: BlockId) -> bool {
        id == self.water || id == self.lava
    }
}

/// Поля `noise_settings`, нужные стадии noise.
#[derive(Debug, Clone)]
pub struct NoiseSettings {
    pub min_y: i32,
    pub height: i32,
    pub size_horizontal: i32,
    pub size_vertical: i32,
    pub sea_level: i32,
    pub aquifers_enabled: bool,
    pub ore_veins_enabled: bool,
    pub legacy_random_source: bool,
    pub default_block: String,
    pub default_fluid: String,
}

impl NoiseSettings {
    pub fn from_json(v: &Value) -> Result<Self> {
        let noise = v.get("noise").ok_or("нет noise")?;
        let int = |o: &Value, k: &str| -> Result<i32> {
            o.get(k)
                .and_then(Value::as_i64)
                .map(|i| i as i32)
                .ok_or_else(|| format!("нет поля {k}"))
        };
        let flag = |k: &str| -> Result<bool> {
            v.get(k)
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("нет поля {k}"))
        };
        let state = |k: &str| -> Result<String> {
            v.get(k)
                .and_then(|s| s.get("Name"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| format!("нет поля {k}"))
        };
        Ok(Self {
            min_y: int(noise, "min_y")?,
            height: int(noise, "height")?,
            size_horizontal: int(noise, "size_horizontal")?,
            size_vertical: int(noise, "size_vertical")?,
            sea_level: int(v, "sea_level")?,
            aquifers_enabled: flag("aquifers_enabled")?,
            ore_veins_enabled: flag("ore_veins_enabled")?,
            legacy_random_source: flag("legacy_random_source")?,
            default_block: state("default_block")?,
            default_fluid: state("default_fluid")?,
        })
    }

    pub fn cell_width(&self) -> i32 {
        self.size_horizontal * 4
    }

    pub fn cell_height(&self) -> i32 {
        self.size_vertical * 4
    }
}

/// Позиционные фабрики двух семейств ГСЧ.
pub(crate) enum Factory {
    Legacy(LegacyPositional),
    Xoroshiro(XoroshiroPositional),
}

#[derive(Clone)]
pub(crate) enum AnyRandom {
    Legacy(LegacyRandom),
    Xoroshiro(XoroshiroRandom),
}

macro_rules! any_random {
    ($self:ident, $r:ident => $e:expr) => {
        match $self {
            AnyRandom::Legacy($r) => $e,
            AnyRandom::Xoroshiro($r) => $e,
        }
    };
}

impl Factory {
    /// Корневая фабрика мира: `Random(seed).forkPositional()` нужного семейства.
    pub(crate) fn root(seed: i64, legacy: bool) -> Self {
        if legacy {
            Factory::Legacy(LegacyRandom::new(seed).fork_positional())
        } else {
            Factory::Xoroshiro(XoroshiroRandom::new(seed).fork_positional())
        }
    }

    pub(crate) fn at(&self, x: i32, y: i32, z: i32) -> AnyRandom {
        match self {
            Factory::Legacy(f) => AnyRandom::Legacy(f.at(x, y, z)),
            Factory::Xoroshiro(f) => AnyRandom::Xoroshiro(f.at(x, y, z)),
        }
    }

    /// `fromHashOf(name)`.
    pub(crate) fn named(&self, name: &str) -> AnyRandom {
        match self {
            Factory::Legacy(f) => AnyRandom::Legacy(f.named(name)),
            Factory::Xoroshiro(f) => AnyRandom::Xoroshiro(f.named(name)),
        }
    }

    /// Шум по имени записи `noise`: `NormalNoise.create(root.fromHashOf(name), ...)`.
    pub(crate) fn create_noise(
        &self,
        name: &str,
        first_octave: i32,
        amplitudes: &[f64],
    ) -> NormalNoise {
        match self.named(name) {
            AnyRandom::Legacy(mut r) => NormalNoise::create(&mut r, first_octave, amplitudes),
            AnyRandom::Xoroshiro(mut r) => NormalNoise::create(&mut r, first_octave, amplitudes),
        }
    }
}

impl AnyRandom {
    pub(crate) fn next_int_bounded(&mut self, bound: i32) -> i32 {
        any_random!(self, r => r.next_int_bounded(bound))
    }

    pub(crate) fn next_int_between_inclusive(&mut self, min: i32, max: i32) -> i32 {
        any_random!(self, r => r.next_int_between_inclusive(min, max))
    }

    pub(crate) fn next_float(&mut self) -> f32 {
        any_random!(self, r => r.next_float())
    }

    pub(crate) fn next_double(&mut self) -> f64 {
        any_random!(self, r => r.next_double())
    }

    pub(crate) fn next_bool(&mut self) -> bool {
        any_random!(self, r => r.next_bool())
    }

    pub(crate) fn fork_positional(&mut self) -> Factory {
        match self {
            AnyRandom::Legacy(r) => Factory::Legacy(r.fork_positional()),
            AnyRandom::Xoroshiro(r) => Factory::Xoroshiro(r.fork_positional()),
        }
    }
}

/// Все, что одинаково для всех чанков одного измерения мира с данным зерном.
pub struct WorldNoise {
    pub biome_store: crate::biome_source::BiomeStore,
    pub graph: Graph,
    pub router: Router,
    pub noises: Noises,
    pub settings: NoiseSettings,
    pub states: BlockStates,
    /// Слои плоского мира снизу вверх от `min_y`; `None` это мир из шума.
    pub flat: Option<Vec<BlockId>>,
    /// Прочитанные шаблоны и пулы построек: их читают все генераторы этого измерения.
    pub(crate) parts: crate::structure::Parts,
    aquifer_random: Factory,
    ore_random: Factory,
}

impl WorldNoise {
    pub fn new(data: &DataDir, settings_id: &str, seed: i64) -> Result<Self> {
        let json = data.worldgen("noise_settings", &full_id(settings_id))?;
        let settings = NoiseSettings::from_json(&json)?;
        let mut b = Builder::new(data);
        let router = b.router(&json)?;
        let graph = b.finish();
        let noises = Noises::new(&graph, seed, settings.legacy_random_source)?;
        let (aquifer_random, ore_random) = if settings.legacy_random_source {
            let root = LegacyRandom::new(seed).fork_positional();
            let mut a = root.named("minecraft:aquifer");
            let mut o = root.named("minecraft:ore");
            (
                Factory::Legacy(a.fork_positional()),
                Factory::Legacy(o.fork_positional()),
            )
        } else {
            let root = XoroshiroRandom::new(seed).fork_positional();
            let mut a = root.named("minecraft:aquifer");
            let mut o = root.named("minecraft:ore");
            (
                Factory::Xoroshiro(a.fork_positional()),
                Factory::Xoroshiro(o.fork_positional()),
            )
        };
        let states = BlockStates::new(
            BlockRegistry::vanilla(data)?,
            &settings.default_block,
            &settings.default_fluid,
        );
        Ok(Self {
            parts: Default::default(),
            biome_store: crate::biome_source::BiomeStore::new(settings.min_y, settings.height),
            graph,
            router,
            noises,
            settings,
            states,
            flat: None,
            aquifer_random,
            ore_random,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FluidStatus {
    level: i32,
    fluid: BlockId,
}

impl FluidStatus {
    fn at(&self, y: i32, air: BlockId) -> BlockId {
        if y < self.level { self.fluid } else { air }
    }
}

const NONE: u32 = u32::MAX;
const WAY_BELOW_MIN_Y: i32 = -2032 << 4;

struct Interpolator {
    wrapped: NodeId,
    slice0: Vec<f64>,
    slice1: Vec<f64>,
    n000: f64,
    n001: f64,
    n100: f64,
    n101: f64,
    n010: f64,
    n011: f64,
    n110: f64,
    n111: f64,
    /// Заготовка для заполнения ячейки: ступени по x и y при `key = (x, y)` внутри ячейки.
    key: (i32, i32),
    p: f64,
    q: f64,
}

impl Interpolator {
    /// Три ступени линейной интерполяции по y, x и z, как `updateForY/X/Z` ванили.
    #[inline]
    fn value_at(&self, fx: f64, fy: f64, fz: f64) -> f64 {
        let xz00 = lerp(fy, self.n000, self.n010);
        let xz10 = lerp(fy, self.n100, self.n110);
        let xz01 = lerp(fy, self.n001, self.n011);
        let xz11 = lerp(fy, self.n101, self.n111);
        let z0 = lerp(fx, xz00, xz10);
        let z1 = lerp(fx, xz01, xz11);
        lerp(fz, z0, z1)
    }
}

struct FlatCache {
    values: Vec<f64>,
    ready: bool,
}

struct Cache2D {
    last: Option<(i32, i32)>,
    value: f64,
}

struct Aquifer {
    enabled: bool,
    min_grid_x: i32,
    min_grid_y: i32,
    min_grid_z: i32,
    grid_size_x: i32,
    grid_size_z: i32,
    skip_sampling_above_y: i32,
    locations: Vec<Option<(i32, i32, i32)>>,
    statuses: Vec<Option<FluidStatus>>,
    should_schedule_fluid_update: bool,
}

pub struct NoiseChunk<'a> {
    world: &'a WorldNoise,
    cell_width: i32,
    cell_height: i32,
    cell_count_xz: i32,
    cell_count_y: i32,
    cell_noise_min_y: i32,
    first_cell_x: i32,
    first_cell_z: i32,
    first_noise_x: i32,
    first_noise_z: i32,
    noise_size_xz: i32,
    interpolators: Vec<Interpolator>,
    interp_of: Vec<u32>,
    flats: Vec<FlatCache>,
    flat_of: Vec<u32>,
    caches2d: Vec<Cache2D>,
    cache2d_of: Vec<u32>,
    /// Пропускать расчет ячеек, знак плотности которых ясен по углам.
    cell_skip: bool,
    /// Значения `final_density + beardifier` по ячейке (`CacheAllInCell`).
    cell_values: Vec<f64>,
    cell_start_x: i32,
    cell_start_y: i32,
    cell_start_z: i32,
    in_cell_x: i32,
    in_cell_y: i32,
    in_cell_z: i32,
    factor_x: f64,
    factor_y: f64,
    factor_z: f64,
    /// Память общих подвыражений: включена только при заполнении срезов, где восемь
    /// интерполяторов считаются в одних и тех же точках.
    memo: PointMemo,
    memo_on: bool,
    memo_cur: (i32, i32, i32),
    interpolating: bool,
    filling_cell: bool,
    preliminary: crate::fxhash::FxHashMap<(i32, i32), i32>,
    aquifer: Aquifer,
    /// Подгонка рельефа под структуры; без нее добавка равна нулю.
    beard: Option<std::sync::Arc<crate::structure::beardifier::Beardifier>>,
}

impl<'a> NoiseChunk<'a> {
    /// Подключает `Beardifier` чанка (`NoiseChunk.forChunk` с бородой из структур).
    pub fn with_beardifier(
        mut self,
        beard: std::sync::Arc<crate::structure::beardifier::Beardifier>,
    ) -> Self {
        if !beard.is_empty() {
            self.beard = Some(beard);
        }
        self
    }

    /// Считать плотность в каждом блоке (для проверки пропуска ячеек).
    pub fn without_cell_skip(mut self) -> Self {
        self.cell_skip = false;
        self
    }

    pub fn new(world: &'a WorldNoise, chunk_x: i32, chunk_z: i32) -> Self {
        Self::with_origin(
            world,
            chunk_x * 16,
            chunk_z * 16,
            16 / world.settings.cell_width(),
        )
    }

    /// Конструктор ванили: начало в блоках и число ячеек по горизонтали (для колонки одна).
    pub fn with_origin(world: &'a WorldNoise, min_x: i32, min_z: i32, cell_count_xz: i32) -> Self {
        let s = &world.settings;
        let cell_width = s.cell_width();
        let cell_height = s.cell_height();
        let g = &world.graph;
        let mut me = Self {
            world,
            cell_width,
            cell_height,
            cell_count_xz,
            cell_count_y: s.height.div_euclid(cell_height),
            cell_noise_min_y: s.min_y.div_euclid(cell_height),
            first_cell_x: min_x.div_euclid(cell_width),
            first_cell_z: min_z.div_euclid(cell_width),
            first_noise_x: min_x >> 2,
            first_noise_z: min_z >> 2,
            noise_size_xz: (cell_count_xz * cell_width) >> 2,
            interpolators: Vec::new(),
            interp_of: vec![NONE; g.len()],
            flats: Vec::new(),
            flat_of: vec![NONE; g.len()],
            caches2d: Vec::new(),
            cache2d_of: vec![NONE; g.len()],
            cell_values: vec![0.0; (cell_width * cell_width * cell_height) as usize],
            cell_start_x: 0,
            cell_start_y: 0,
            cell_start_z: 0,
            in_cell_x: 0,
            in_cell_y: 0,
            in_cell_z: 0,
            factor_x: 0.0,
            factor_y: 0.0,
            factor_z: 0.0,
            memo: PointMemo::new(&world.graph),
            memo_on: false,
            memo_cur: (0, 0, 0),
            interpolating: false,
            filling_cell: false,
            preliminary: Default::default(),
            cell_skip: true,
            beard: None,
            aquifer: Aquifer {
                enabled: s.aquifers_enabled,
                min_grid_x: 0,
                min_grid_y: 0,
                min_grid_z: 0,
                grid_size_x: 0,
                grid_size_z: 0,
                skip_sampling_above_y: 0,
                locations: Vec::new(),
                statuses: Vec::new(),
                should_schedule_fluid_update: false,
            },
        };
        me.register_nodes();
        if s.aquifers_enabled {
            me.init_aquifer(min_x >> 4, min_z >> 4);
        }
        me
    }

    /// Находит кэши и интерполяторы среди узлов, достижимых из корней, и заполняет
    /// `flat_cache` (в порядке возрастания номеров: дочерние узлы идут раньше родителей).
    fn register_nodes(&mut self) {
        let world = self.world;
        let g = &world.graph;
        let r = &world.router;
        let roots = [
            r.barrier,
            r.fluid_level_floodedness,
            r.fluid_level_spread,
            r.lava,
            r.erosion,
            r.depth,
            r.preliminary_surface_level,
            r.final_density,
            r.vein_toggle,
            r.vein_ridged,
            r.vein_gap,
        ];
        // Проход A: все достижимые узлы (кэши по 2D нужны в любом контексте).
        let mut seen = vec![false; g.len()];
        let mut stack: Vec<NodeId> = roots.to_vec();
        while let Some(id) = stack.pop() {
            if std::mem::replace(&mut seen[id as usize], true) {
                continue;
            }
            stack.extend(g.children(id));
        }
        let size_xz = (self.noise_size_xz + 1) as usize;
        for id in 0..g.len() as NodeId {
            if !seen[id as usize] {
                continue;
            }
            if let Node::Marker { kind, wrapped } = g.node(id) {
                match kind {
                    MarkerKind::FlatCache => {
                        self.flat_of[id as usize] = self.flats.len() as u32;
                        self.flats.push(FlatCache {
                            values: vec![0.0; size_xz * size_xz],
                            ready: false,
                        });
                        // Заполнение: вложенные кэши уже готовы.
                        let mut values = vec![0.0; size_xz * size_xz];
                        for x in 0..size_xz {
                            for z in 0..size_xz {
                                let bx = (self.first_noise_x + x as i32) << 2;
                                let bz = (self.first_noise_z + z as i32) << 2;
                                values[x + z * size_xz] = self.eval(*wrapped, Cx::point(bx, 0, bz));
                            }
                        }
                        let idx = self.flat_of[id as usize] as usize;
                        self.flats[idx].values = values;
                        self.flats[idx].ready = true;
                    }
                    MarkerKind::Cache2D => {
                        self.cache2d_of[id as usize] = self.caches2d.len() as u32;
                        self.caches2d.push(Cache2D {
                            last: None,
                            value: 0.0,
                        });
                    }
                    _ => {}
                }
            }
        }
        // Проход B: интерполяторы только на путях с контекстом чанка.
        let mut seen = vec![false; g.len()];
        let mut stack: Vec<(NodeId, bool)> = [
            r.barrier,
            r.preliminary_surface_level,
            r.final_density,
            r.vein_toggle,
            r.vein_ridged,
            r.vein_gap,
        ]
        .iter()
        .map(|&n| (n, true))
        .collect();
        let slice_len = ((self.cell_count_xz + 1) * (self.cell_count_y + 1)) as usize;
        let mut found = Vec::new();
        while let Some((id, chunk)) = stack.pop() {
            let key = id as usize;
            if !chunk {
                continue;
            }
            if std::mem::replace(&mut seen[key], true) {
                continue;
            }
            match g.node(id) {
                Node::Marker {
                    kind: MarkerKind::Interpolated,
                    wrapped,
                } => {
                    found.push((id, *wrapped));
                    stack.push((*wrapped, true));
                }
                Node::Marker {
                    kind: MarkerKind::FlatCache,
                    ..
                } => {}
                Node::FindTopSurface { upper_bound, .. } => stack.push((*upper_bound, true)),
                _ => stack.extend(g.children(id).into_iter().map(|c| (c, true))),
            }
        }
        found.sort_unstable();
        for (id, wrapped) in found {
            self.interp_of[id as usize] = self.interpolators.len() as u32;
            self.interpolators.push(Interpolator {
                wrapped,
                slice0: vec![0.0; slice_len],
                slice1: vec![0.0; slice_len],
                n000: 0.0,
                n001: 0.0,
                n100: 0.0,
                n101: 0.0,
                n010: 0.0,
                n011: 0.0,
                n110: 0.0,
                n111: 0.0,
                key: (-1, -1),
                p: 0.0,
                q: 0.0,
            });
        }
    }

    fn eval(&mut self, id: NodeId, cx: Cx) -> f64 {
        let world = self.world;
        world.graph.eval(self, id, cx)
    }

    fn here(&self) -> Cx {
        Cx {
            x: self.cell_start_x + self.in_cell_x,
            y: self.cell_start_y + self.in_cell_y,
            z: self.cell_start_z + self.in_cell_z,
            chunk: true,
        }
    }

    // уровень поверхности

    fn preliminary_surface_level(&mut self, sample_x: i32, sample_z: i32) -> i32 {
        let qx = (sample_x >> 2) << 2;
        let qz = (sample_z >> 2) << 2;
        if let Some(&v) = self.preliminary.get(&(qx, qz)) {
            return v;
        }
        let root = self.world.router.preliminary_surface_level;
        let v = floor(self.eval(root, Cx::point(qx, 0, qz)));
        self.preliminary.insert((qx, qz), v);
        v
    }

    fn max_preliminary_surface_level(
        &mut self,
        min_x: i32,
        min_z: i32,
        max_x: i32,
        max_z: i32,
    ) -> i32 {
        let mut max_y = i32::MIN;
        let mut z = min_z;
        while z <= max_z {
            let mut x = min_x;
            while x <= max_x {
                max_y = max_y.max(self.preliminary_surface_level(x, z));
                x += 4;
            }
            z += 4;
        }
        max_y
    }

    // интерполяция

    fn fill_slice(&mut self, slice0: bool, cell_x: i32) {
        self.cell_start_x = cell_x * self.cell_width;
        self.in_cell_x = 0;
        self.memo_on = true;
        for cell_z_index in 0..=self.cell_count_xz {
            self.cell_start_z = (self.first_cell_z + cell_z_index) * self.cell_width;
            self.in_cell_z = 0;
            // Сначала точка, потом интерполяторы: общие узлы считаются один раз на точку.
            for cell_y_index in 0..=self.cell_count_y {
                self.cell_start_y = (cell_y_index + self.cell_noise_min_y) * self.cell_height;
                self.in_cell_y = 0;
                let here = self.here();
                self.memo.advance(here.x, here.y, here.z);
                self.memo_cur = (here.x, here.y, here.z);
                for i in 0..self.interpolators.len() {
                    let wrapped = self.interpolators[i].wrapped;
                    let v = self.eval(wrapped, here);
                    let at = (cell_z_index * (self.cell_count_y + 1) + cell_y_index) as usize;
                    let it = &mut self.interpolators[i];
                    if slice0 {
                        it.slice0[at] = v;
                    } else {
                        it.slice1[at] = v;
                    }
                }
            }
        }
        self.memo_on = false;
    }

    pub fn initialize_for_first_cell_x(&mut self) {
        assert!(!self.interpolating, "интерполяция уже начата");
        self.interpolating = true;
        self.fill_slice(true, self.first_cell_x);
    }

    pub fn advance_cell_x(&mut self, cell_x_index: i32) {
        self.fill_slice(false, self.first_cell_x + cell_x_index + 1);
        self.cell_start_x = (self.first_cell_x + cell_x_index) * self.cell_width;
    }

    pub fn swap_slices(&mut self) {
        for it in &mut self.interpolators {
            std::mem::swap(&mut it.slice0, &mut it.slice1);
        }
    }

    pub fn stop_interpolation(&mut self) {
        assert!(self.interpolating);
        self.interpolating = false;
    }

    pub fn select_cell_yz(&mut self, cell_y_index: i32, cell_z_index: i32) {
        let row = (self.cell_count_y + 1) as usize;
        let (y, z) = (cell_y_index as usize, cell_z_index as usize);
        for it in &mut self.interpolators {
            it.n000 = it.slice0[z * row + y];
            it.n001 = it.slice0[(z + 1) * row + y];
            it.n100 = it.slice1[z * row + y];
            it.n101 = it.slice1[(z + 1) * row + y];
            it.n010 = it.slice0[z * row + y + 1];
            it.n011 = it.slice0[(z + 1) * row + y + 1];
            it.n110 = it.slice1[z * row + y + 1];
            it.n111 = it.slice1[(z + 1) * row + y + 1];
            it.key = (-1, -1);
        }
        self.cell_start_y = (cell_y_index + self.cell_noise_min_y) * self.cell_height;
        self.cell_start_z = (self.first_cell_z + cell_z_index) * self.cell_width;
        let final_density = self.world.router.final_density;
        // Если по углам ячейки видно, что плотность во всех ее блоках положительна, или что она не
        // положительна и никто не читает ее значение (выше зоны аквифера читают только знак),
        // то значения блоков не считаются: потребителям хватает знака.
        if self.cell_skip && self.beard.is_none() {
            // Запас на округление: значения плотности порядка единиц.
            const MARGIN: f64 = 1e-6;
            let (lo, hi) = self.cell_density_bounds(final_density);
            let sign_only =
                !self.aquifer.enabled || self.cell_start_y > self.aquifer.skip_sampling_above_y;
            if lo > MARGIN {
                self.cell_values.fill(1.0);
                return;
            }
            if hi < -MARGIN && sign_only {
                self.cell_values.fill(-1.0);
                return;
            }
        }
        self.filling_cell = true;
        // Заполнение кэша ячейки: порядок как у `fillAllDirectly`.
        let mut index = 0usize;
        for y_in_cell in (0..self.cell_height).rev() {
            self.in_cell_y = y_in_cell;
            for x_in_cell in 0..self.cell_width {
                self.in_cell_x = x_in_cell;
                for z_in_cell in 0..self.cell_width {
                    self.in_cell_z = z_in_cell;
                    // `add(final_density, beardifier)`.
                    let here = self.here();
                    let beard = self
                        .beard
                        .as_ref()
                        .map_or(0.0, |b| b.compute(here.x, here.y, here.z));
                    let v = self.eval(final_density, here) + beard;
                    self.cell_values[index] = v;
                    index += 1;
                }
            }
        }
        self.filling_cell = false;
    }

    /// Границы `final_density` во всех блоках текущей ячейки по значениям ее углов.
    fn cell_density_bounds(&self, final_density: NodeId) -> (f64, f64) {
        let hull = |id: NodeId| -> Option<(f64, f64)> {
            let i = self.interp_of[id as usize];
            if i == NONE {
                return None;
            }
            let it = &self.interpolators[i as usize];
            let v = [
                it.n000, it.n001, it.n010, it.n011, it.n100, it.n101, it.n110, it.n111,
            ];
            let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let eps = 1e-9 * (1.0 + lo.abs().max(hi.abs()));
            Some((lo - eps, hi + eps))
        };
        self.world.graph.interval(final_density, &hull)
    }

    /// Следующие три метода только запоминают долю по оси: значение интерполятора считается,
    /// когда его читают (`Interpolator::value_at`), а читают его немногие функции (жилы руды).
    pub fn update_for_y(&mut self, pos_y: i32, factor_y: f64) {
        self.in_cell_y = pos_y - self.cell_start_y;
        self.factor_y = factor_y;
    }

    pub fn update_for_x(&mut self, pos_x: i32, factor_x: f64) {
        self.in_cell_x = pos_x - self.cell_start_x;
        self.factor_x = factor_x;
    }

    pub fn update_for_z(&mut self, pos_z: i32, factor_z: f64) {
        self.in_cell_z = pos_z - self.cell_start_z;
        self.factor_z = factor_z;
    }

    // состояние блока

    /// `getInterpolatedState`: `None` означает блок по умолчанию (камень).
    pub fn interpolated_state(&mut self) -> Option<BlockId> {
        let cx = self.here();
        let density = self.full_density(cx);
        if let Some(s) = self.aquifer_substance(cx, density) {
            return Some(s);
        }
        if self.world.settings.ore_veins_enabled {
            return self.vein_state(cx);
        }
        None
    }

    fn full_density(&mut self, cx: Cx) -> f64 {
        let (x, y, z) = (self.in_cell_x, self.in_cell_y, self.in_cell_z);
        let (w, h) = (self.cell_width, self.cell_height);
        if x >= 0 && y >= 0 && z >= 0 && x < w && y < h && z < w {
            self.cell_values[(((h - 1 - y) * w + x) * w + z) as usize]
        } else {
            let final_density = self.world.router.final_density;
            self.eval(final_density, cx) + 0.0
        }
    }

    fn vein_state(&mut self, cx: Cx) -> Option<BlockId> {
        let world = self.world;
        let st = &world.states;
        let r = &world.router;
        let toggle = self.eval(r.vein_toggle, cx);
        let pos_y = cx.y;
        let copper = toggle > 0.0;
        let (ore, raw, filler, min_y, max_y) = if copper {
            (st.copper_ore, st.raw_copper_block, st.granite, 0, 50)
        } else {
            (st.deepslate_iron_ore, st.raw_iron_block, st.tuff, -60, -8)
        };
        let ridged_toggle = toggle.abs();
        let from_top = max_y - pos_y;
        let from_bottom = pos_y - min_y;
        if from_bottom < 0 || from_top < 0 {
            return None;
        }
        let from_edge = from_top.min(from_bottom);
        let edge_roundoff = clamped_map(from_edge as f64, 0.0, 20.0, -0.2, 0.0);
        if ridged_toggle + edge_roundoff < 0.4f32 as f64 {
            return None;
        }
        let mut random = world.ore_random.at(cx.x, pos_y, cx.z);
        if random.next_float() > 0.7f32 {
            return None;
        }
        if self.eval(r.vein_ridged, cx) >= 0.0 {
            return None;
        }
        let richness = clamped_map(
            ridged_toggle,
            0.4f32 as f64,
            0.6f32 as f64,
            0.1f32 as f64,
            0.3f32 as f64,
        );
        if (random.next_float() as f64) < richness && self.eval(r.vein_gap, cx) > -0.3f32 as f64 {
            Some(if random.next_float() < 0.02f32 {
                raw
            } else {
                ore
            })
        } else {
            Some(filler)
        }
    }

    // аквифер

    /// `createFluidPicker`: лава глубоко под землей, иначе уровень моря.
    fn global_fluid(&self, y: i32) -> FluidStatus {
        let s = &self.world.settings;
        if y < (-54).min(s.sea_level) {
            FluidStatus {
                level: -54,
                fluid: self.world.states.lava,
            }
        } else {
            FluidStatus {
                level: s.sea_level,
                fluid: self.world.states.default_fluid,
            }
        }
    }

    fn init_aquifer(&mut self, chunk_x: i32, chunk_z: i32) {
        let s = &self.world.settings;
        let (min_block_y, y_size) = (s.min_y, s.height);
        let min_x = chunk_x * 16;
        let min_z = chunk_z * 16;
        let a = &mut self.aquifer;
        a.min_grid_x = grid_x(min_x - 5);
        let max_grid_x = grid_x(min_x + 15 - 5) + 1;
        a.grid_size_x = max_grid_x - a.min_grid_x + 1;
        a.min_grid_y = grid_y(min_block_y + 1) - 1;
        let max_grid_y = grid_y(min_block_y + y_size + 1) + 1;
        let grid_size_y = max_grid_y - a.min_grid_y + 1;
        a.min_grid_z = grid_z(min_z - 5);
        let max_grid_z = grid_z(min_z + 15 - 5) + 1;
        a.grid_size_z = max_grid_z - a.min_grid_z + 1;
        let total = (a.grid_size_x * grid_size_y * a.grid_size_z) as usize;
        a.locations = vec![None; total];
        a.statuses = vec![None; total];
        let (mgx, mgz) = (a.min_grid_x, a.min_grid_z);
        let max_surface = self.max_preliminary_surface_level(
            from_grid(mgx, 0),
            from_grid(mgz, 0),
            from_grid(max_grid_x, 9),
            from_grid(max_grid_z, 9),
        );
        let max_adjusted = max_surface + 8;
        let skip_grid_y = grid_y(max_adjusted + 12) + 1;
        self.aquifer.skip_sampling_above_y = skip_grid_y * 12 + 11 - 1;
    }

    fn aquifer_index(&self, gx: i32, gy: i32, gz: i32) -> usize {
        let a = &self.aquifer;
        let (x, y, z) = (gx - a.min_grid_x, gy - a.min_grid_y, gz - a.min_grid_z);
        ((y * a.grid_size_z + z) * a.grid_size_x + x) as usize
    }

    /// Вещество аквифера в точке при нулевой плотности (так его спрашивают карверы).
    pub fn carve_substance(&mut self, x: i32, y: i32, z: i32) -> Option<BlockId> {
        self.aquifer_substance(Cx::point(x, y, z), 0.0)
    }

    /// Ответ водоносного слоя на последний вопрос: помечать ли жидкость для постобработки.
    pub fn schedules_fluid_update(&self) -> bool {
        self.aquifer.should_schedule_fluid_update
    }

    fn aquifer_substance(&mut self, cx: Cx, density: f64) -> Option<BlockId> {
        let world = self.world;
        let air = world.states.air;
        let lava = world.states.lava;
        if !self.aquifer.enabled {
            return if density > 0.0 {
                None
            } else {
                Some(self.global_fluid(cx.y).at(cx.y, air))
            };
        }
        if density > 0.0 {
            self.aquifer.should_schedule_fluid_update = false;
            return None;
        }
        let (pos_x, pos_y, pos_z) = (cx.x, cx.y, cx.z);
        let global = self.global_fluid(pos_y);
        if pos_y > self.aquifer.skip_sampling_above_y {
            self.aquifer.should_schedule_fluid_update = false;
            return Some(global.at(pos_y, air));
        }
        if global.at(pos_y, air) == lava {
            self.aquifer.should_schedule_fluid_update = false;
            return Some(lava);
        }
        let x_anchor = grid_x(pos_x - 5);
        let y_anchor = grid_y(pos_y + 1);
        let z_anchor = grid_z(pos_z - 5);
        let mut dist = [i32::MAX; 4];
        let mut closest = [0usize; 4];
        for x1 in 0..=1 {
            for y1 in -1..=1 {
                for z1 in 0..=1 {
                    let (gx, gy, gz) = (x_anchor + x1, y_anchor + y1, z_anchor + z1);
                    let index = self.aquifer_index(gx, gy, gz);
                    let location = match self.aquifer.locations[index] {
                        Some(l) => l,
                        None => {
                            let mut random = world.aquifer_random.at(gx, gy, gz);
                            let l = (
                                from_grid(gx, random.next_int_bounded(10)),
                                gy * 12 + random.next_int_bounded(9),
                                from_grid(gz, random.next_int_bounded(10)),
                            );
                            self.aquifer.locations[index] = Some(l);
                            l
                        }
                    };
                    let (dx, dy, dz) = (location.0 - pos_x, location.1 - pos_y, location.2 - pos_z);
                    let new_distance = dx * dx + dy * dy + dz * dz;
                    if dist[0] >= new_distance {
                        dist = [new_distance, dist[0], dist[1], dist[2]];
                        closest = [index, closest[0], closest[1], closest[2]];
                    } else if dist[1] >= new_distance {
                        dist = [dist[0], new_distance, dist[1], dist[2]];
                        closest = [closest[0], index, closest[1], closest[2]];
                    } else if dist[2] >= new_distance {
                        dist = [dist[0], dist[1], new_distance, dist[2]];
                        closest = [closest[0], closest[1], index, closest[2]];
                    } else if dist[3] >= new_distance {
                        dist[3] = new_distance;
                        closest[3] = index;
                    }
                }
            }
        }
        let status1 = self.aquifer_status(closest[0]);
        let similarity12 = similarity(dist[0], dist[1]);
        let fluid_state = status1.at(pos_y, air);
        if similarity12 <= 0.0 {
            if similarity12 >= flowing_update_similarity() {
                let status2 = self.aquifer_status(closest[1]);
                self.aquifer.should_schedule_fluid_update = status1 != status2;
            } else {
                self.aquifer.should_schedule_fluid_update = false;
            }
            return Some(fluid_state);
        }
        let default_fluid = world.states.default_fluid;
        if fluid_state == default_fluid && self.global_fluid(pos_y - 1).at(pos_y - 1, air) == lava {
            self.aquifer.should_schedule_fluid_update = true;
            return Some(fluid_state);
        }
        let mut barrier_noise = f64::NAN;
        let status2 = self.aquifer_status(closest[1]);
        let barrier12 =
            similarity12 * self.calculate_pressure(cx, &mut barrier_noise, status1, status2);
        if density + barrier12 > 0.0 {
            self.aquifer.should_schedule_fluid_update = false;
            return None;
        }
        let status3 = self.aquifer_status(closest[2]);
        let similarity13 = similarity(dist[0], dist[2]);
        if similarity13 > 0.0 {
            let barrier13 = similarity12
                * similarity13
                * self.calculate_pressure(cx, &mut barrier_noise, status1, status3);
            if density + barrier13 > 0.0 {
                self.aquifer.should_schedule_fluid_update = false;
                return None;
            }
        }
        let similarity23 = similarity(dist[1], dist[2]);
        if similarity23 > 0.0 {
            let barrier23 = similarity12
                * similarity23
                * self.calculate_pressure(cx, &mut barrier_noise, status2, status3);
            if density + barrier23 > 0.0 {
                self.aquifer.should_schedule_fluid_update = false;
                return None;
            }
        }
        let flowing = flowing_update_similarity();
        let may_flow12 = status1 != status2;
        let may_flow23 = similarity23 >= flowing && status2 != status3;
        let may_flow13 = similarity13 >= flowing && status1 != status3;
        if !may_flow12 && !may_flow23 && !may_flow13 {
            let status4 = self.aquifer_status(closest[3]);
            self.aquifer.should_schedule_fluid_update = similarity13 >= flowing
                && similarity(dist[0], dist[3]) >= flowing
                && status1 != status4;
        } else {
            self.aquifer.should_schedule_fluid_update = true;
        }
        Some(fluid_state)
    }

    fn calculate_pressure(
        &mut self,
        cx: Cx,
        barrier_noise: &mut f64,
        s1: FluidStatus,
        s2: FluidStatus,
    ) -> f64 {
        let world = self.world;
        let (lava, water) = (world.states.lava, world.states.default_fluid);
        let air = world.states.air;
        let pos_y = cx.y;
        let type1 = s1.at(pos_y, air);
        let type2 = s2.at(pos_y, air);
        if (type1 == lava && type2 == water) || (type1 == water && type2 == lava) {
            return 2.0;
        }
        let fluid_y_diff = (s1.level - s2.level).abs();
        if fluid_y_diff == 0 {
            return 0.0;
        }
        let average_fluid_y = 0.5 * (s1.level + s2.level) as f64;
        let how_far_above = pos_y as f64 + 0.5 - average_fluid_y;
        let base_value = fluid_y_diff as f64 / 2.0;
        let distance_from_edge = base_value - how_far_above.abs();
        let gradient = if how_far_above > 0.0 {
            let center = 0.0 + distance_from_edge;
            if center > 0.0 {
                center / 1.5
            } else {
                center / 2.5
            }
        } else {
            let center = 3.0 + distance_from_edge;
            if center > 0.0 {
                center / 3.0
            } else {
                center / 10.0
            }
        };
        let out_of_range = gradient < -2.0 || gradient > 2.0;
        let noise_value = if !out_of_range {
            if barrier_noise.is_nan() {
                *barrier_noise = self.eval(world.router.barrier, cx);
            }
            *barrier_noise
        } else {
            0.0
        };
        2.0 * (noise_value + gradient)
    }

    fn aquifer_status(&mut self, index: usize) -> FluidStatus {
        if let Some(s) = self.aquifer.statuses[index] {
            return s;
        }
        let (x, y, z) = self.aquifer.locations[index].expect("положение аквифера не вычислено");
        let status = self.compute_fluid(x, y, z);
        self.aquifer.statuses[index] = Some(status);
        status
    }

    fn compute_fluid(&mut self, x: i32, y: i32, z: i32) -> FluidStatus {
        const OFFSETS: [(i32, i32); 13] = [
            (0, 0),
            (-2, -1),
            (-1, -1),
            (0, -1),
            (1, -1),
            (-3, 0),
            (-2, 0),
            (-1, 0),
            (1, 0),
            (-2, 1),
            (-1, 1),
            (0, 1),
            (1, 1),
        ];
        let air = self.world.states.air;
        let global = self.global_fluid(y);
        let mut lowest_preliminary = i32::MAX;
        let top_of_cell = y + 12;
        let bottom_of_cell = y - 12;
        let mut surface_at_center_under_global_fluid = false;
        for (ox, oz) in OFFSETS {
            let sample_x = x + (ox << 4);
            let sample_z = z + (oz << 4);
            let preliminary = self.preliminary_surface_level(sample_x, sample_z);
            let adjusted = preliminary + 8;
            let start = ox == 0 && oz == 0;
            if start && bottom_of_cell > adjusted {
                return global;
            }
            let top_pokes_above = top_of_cell > adjusted;
            if top_pokes_above || start {
                let global_at_surface = self.global_fluid(adjusted);
                if global_at_surface.at(adjusted, air) != air {
                    if start {
                        surface_at_center_under_global_fluid = true;
                    }
                    if top_pokes_above {
                        return global_at_surface;
                    }
                }
            }
            lowest_preliminary = lowest_preliminary.min(preliminary);
        }
        let level = self.compute_surface_level(
            x,
            y,
            z,
            global,
            lowest_preliminary,
            surface_at_center_under_global_fluid,
        );
        let fluid = self.compute_fluid_type(x, y, z, global, level);
        FluidStatus { level, fluid }
    }

    fn compute_surface_level(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        global: FluidStatus,
        lowest_preliminary: i32,
        surface_at_center_under_global_fluid: bool,
    ) -> i32 {
        let r = self.world.router;
        let cx = Cx::point(x, y, z);
        let (partially, fully);
        // `OverworldBiomeBuilder.isDeepDarkRegion`
        if self.eval(r.erosion, cx) < -0.225f32 as f64 && self.eval(r.depth, cx) > 0.9f32 as f64 {
            partially = -1.0;
            fully = -1.0;
        } else {
            let distance_below_surface = lowest_preliminary + 8 - y;
            let factor = if surface_at_center_under_global_fluid {
                clamped_map(distance_below_surface as f64, 0.0, 64.0, 1.0, 0.0)
            } else {
                0.0
            };
            let noise_value =
                crate::jmath::clamp(self.eval(r.fluid_level_floodedness, cx), -1.0, 1.0);
            let fully_threshold = map(factor, 1.0, 0.0, -0.3, 0.8);
            let partially_threshold = map(factor, 1.0, 0.0, -0.8, 0.4);
            partially = noise_value - partially_threshold;
            fully = noise_value - fully_threshold;
        }
        if fully > 0.0 {
            global.level
        } else if partially > 0.0 {
            self.randomized_fluid_surface_level(x, y, z, lowest_preliminary)
        } else {
            WAY_BELOW_MIN_Y
        }
    }

    fn randomized_fluid_surface_level(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        lowest_preliminary: i32,
    ) -> i32 {
        let cell_x = x.div_euclid(16);
        let cell_y = y.div_euclid(40);
        let cell_z = z.div_euclid(16);
        let middle_y = cell_y * 40 + 20;
        let spread_root = self.world.router.fluid_level_spread;
        let spread = self.eval(spread_root, Cx::point(cell_x, cell_y, cell_z)) * 10.0;
        let quantized = floor(spread / 3.0) * 3;
        lowest_preliminary.min(middle_y + quantized)
    }

    fn compute_fluid_type(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        global: FluidStatus,
        level: i32,
    ) -> BlockId {
        let lava = self.world.states.lava;
        let mut fluid = global.fluid;
        if level <= -10 && level != WAY_BELOW_MIN_Y && global.fluid != lava {
            let cell_x = x.div_euclid(64);
            let cell_y = y.div_euclid(40);
            let cell_z = z.div_euclid(64);
            let lava_root = self.world.router.lava;
            let lava_noise = self.eval(lava_root, Cx::point(cell_x, cell_y, cell_z));
            if lava_noise.abs() > 0.3 {
                fluid = lava;
            }
        }
        fluid
    }

    // заполнение

    /// Повторяет `NoiseBasedChunkGenerator.doFill`. `out`: блоки чанка, индекс
    /// `((y - min_y) << 8) | (z << 4) | x`; воздух 0. Возвращает номера клеток, помеченных для
    /// постобработки: там жидкость на границе водоносных слоев еще должна растечься.
    pub fn fill(&mut self, chunk_x: i32, chunk_z: i32, out: &mut [BlockId]) -> Vec<u32> {
        let mut marks = Vec::new();
        if let Some(layers) = &self.world.flat {
            for (layer, &state) in out.chunks_mut(256).zip(layers) {
                layer.fill(state);
            }
            return marks;
        }
        let s = &self.world.settings;
        let min_y = s.min_y;
        let default_block = self.world.states.default_block;
        let (cw, ch) = (self.cell_width, self.cell_height);
        let cell_min_y = min_y.div_euclid(ch);
        let cell_count_y = self.cell_count_y;
        let (start_x, start_z) = (chunk_x * 16, chunk_z * 16);
        self.initialize_for_first_cell_x();
        for cell_x in 0..16 / cw {
            self.advance_cell_x(cell_x);
            for cell_z in 0..16 / cw {
                for cell_y in (0..cell_count_y).rev() {
                    self.select_cell_yz(cell_y, cell_z);
                    for y_in_cell in (0..ch).rev() {
                        let pos_y = (cell_min_y + cell_y) * ch + y_in_cell;
                        self.update_for_y(pos_y, y_in_cell as f64 / ch as f64);
                        for x_in_cell in 0..cw {
                            let pos_x = start_x + cell_x * cw + x_in_cell;
                            self.update_for_x(pos_x, x_in_cell as f64 / cw as f64);
                            for z_in_cell in 0..cw {
                                let pos_z = start_z + cell_z * cw + z_in_cell;
                                self.update_for_z(pos_z, z_in_cell as f64 / cw as f64);
                                let state = self.interpolated_state().unwrap_or(default_block);
                                let idx = (((pos_y - min_y) as usize) << 8)
                                    | (((pos_z & 15) as usize) << 4)
                                    | (pos_x & 15) as usize;
                                out[idx] = state;
                                if self.aquifer.should_schedule_fluid_update
                                    && self.world.states.is_fluid(state)
                                {
                                    marks.push(idx as u32);
                                }
                            }
                        }
                    }
                }
            }
            self.swap_slices();
        }
        self.stop_interpolation();
        marks
    }
}

impl<'a> NoiseChunk<'a> {
    /// `NoiseBasedChunkGenerator.iterateNoiseColumn`: обходит столбец сверху вниз,
    /// `visit(y, состояние)` возвращает `true`, чтобы остановиться.
    fn iterate_column(
        world: &'a WorldNoise,
        block_x: i32,
        block_z: i32,
        mut visit: impl FnMut(i32, BlockId) -> bool,
    ) {
        if let Some(layers) = &world.flat {
            let min_y = world.settings.min_y;
            for (y, &state) in layers.iter().enumerate().rev() {
                if visit(min_y + y as i32, state) {
                    break;
                }
            }
            return;
        }
        let s = &world.settings;
        let (cw, ch) = (s.cell_width(), s.cell_height());
        let cell_min_y = s.min_y.div_euclid(ch);
        let cell_count_y = s.height.div_euclid(ch);
        if cell_count_y <= 0 {
            return;
        }
        let first_x = block_x.div_euclid(cw) * cw;
        let first_z = block_z.div_euclid(cw) * cw;
        let factor_x = f64::from(block_x.rem_euclid(cw)) / f64::from(cw);
        let factor_z = f64::from(block_z.rem_euclid(cw)) / f64::from(cw);
        let mut chunk = Self::with_origin(world, first_x, first_z, 1);
        chunk.initialize_for_first_cell_x();
        chunk.advance_cell_x(0);
        let default_block = world.states.default_block;
        'cells: for cell_y in (0..cell_count_y).rev() {
            chunk.select_cell_yz(cell_y, 0);
            for y_in_cell in (0..ch).rev() {
                let pos_y = (cell_min_y + cell_y) * ch + y_in_cell;
                chunk.update_for_y(pos_y, f64::from(y_in_cell) / f64::from(ch));
                chunk.update_for_x(block_x, factor_x);
                chunk.update_for_z(block_z, factor_z);
                let state = chunk.interpolated_state().unwrap_or(default_block);
                if visit(pos_y, state) {
                    break 'cells;
                }
            }
        }
        chunk.stop_interpolation();
    }

    /// Высота первого сверху блока, для которого `tester` истинно (`y + 1`); `None`, если нет.
    pub fn column_height(
        world: &'a WorldNoise,
        block_x: i32,
        block_z: i32,
        tester: &dyn Fn(BlockId) -> bool,
    ) -> Option<i32> {
        let mut found = None;
        Self::iterate_column(world, block_x, block_z, |y, state| {
            if tester(state) {
                found = Some(y + 1);
                true
            } else {
                false
            }
        });
        found
    }

    /// `getBaseColumn`: состояния столбца снизу вверх, начиная с `min_y` (`NoiseColumn`).
    pub fn base_column(world: &'a WorldNoise, block_x: i32, block_z: i32) -> Vec<BlockId> {
        let mut out = vec![world.states.air; world.settings.height.max(0) as usize];
        let min_y = world.settings.min_y;
        Self::iterate_column(world, block_x, block_z, |y, state| {
            out[(y - min_y) as usize] = state;
            false
        });
        out
    }
}

impl Env for NoiseChunk<'_> {
    const MEMO: bool = true;

    fn noises(&self) -> &Noises {
        &self.world.noises
    }

    fn recall(&mut self, id: NodeId, y_free: bool, cx: &Cx) -> Option<f64> {
        if !self.memo_on || (cx.x, cx.y, cx.z) != self.memo_cur {
            return None;
        }
        self.memo.recall(id, y_free)
    }

    fn remember(&mut self, id: NodeId, y_free: bool, cx: &Cx, value: f64) {
        if self.memo_on && (cx.x, cx.y, cx.z) == self.memo_cur {
            self.memo.remember(id, y_free, value);
        }
    }

    fn marker(
        &mut self,
        graph: &Graph,
        id: NodeId,
        kind: MarkerKind,
        wrapped: NodeId,
        cx: Cx,
    ) -> f64 {
        match kind {
            MarkerKind::Interpolated => {
                let i = self.interp_of[id as usize];
                if !cx.chunk || i == NONE {
                    return graph.eval(self, wrapped, cx);
                }
                if self.filling_cell {
                    // `lerp3` ванили идет по x, затем по y, затем по z: первые две ступени одни
                    // для всех `z` внутри ячейки, поэтому считаются раз на пару (x, y).
                    let key = (self.in_cell_x, self.in_cell_y);
                    let a3 = self.in_cell_z as f64 / self.cell_width as f64;
                    let it = &mut self.interpolators[i as usize];
                    if it.key != key {
                        let a1 = key.0 as f64 / self.cell_width as f64;
                        let a2 = key.1 as f64 / self.cell_height as f64;
                        it.p = lerp(a2, lerp(a1, it.n000, it.n100), lerp(a1, it.n010, it.n110));
                        it.q = lerp(a2, lerp(a1, it.n001, it.n101), lerp(a1, it.n011, it.n111));
                        it.key = key;
                    }
                    lerp(a3, it.p, it.q)
                } else {
                    let it = &self.interpolators[i as usize];
                    it.value_at(self.factor_x, self.factor_y, self.factor_z)
                }
            }
            MarkerKind::FlatCache => {
                let i = self.flat_of[id as usize];
                if i != NONE && self.flats[i as usize].ready {
                    let size = self.noise_size_xz + 1;
                    let x = (cx.x >> 2) - self.first_noise_x;
                    let z = (cx.z >> 2) - self.first_noise_z;
                    if x >= 0 && z >= 0 && x < size && z < size {
                        return self.flats[i as usize].values[(x + z * size) as usize];
                    }
                }
                graph.eval(self, wrapped, cx)
            }
            MarkerKind::Cache2D => {
                let i = self.cache2d_of[id as usize];
                if i == NONE {
                    return graph.eval(self, wrapped, cx);
                }
                let c = &self.caches2d[i as usize];
                if c.last == Some((cx.x, cx.z)) {
                    return c.value;
                }
                let v = graph.eval(self, wrapped, cx);
                let c = &mut self.caches2d[i as usize];
                c.last = Some((cx.x, cx.z));
                c.value = v;
                v
            }
            // Кэш последней точки не меняет значение; смешивание со старым миром не включено.
            MarkerKind::CacheOnce | MarkerKind::CacheAllInCell | MarkerKind::BlendDensity => {
                graph.eval(self, wrapped, cx)
            }
        }
    }
}

/// `Mth.map(double, ...)`.
fn map(value: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    lerp((value - from_min) / (from_max - from_min), to_min, to_max)
}

fn similarity(d1: i32, d2: i32) -> f64 {
    1.0 - d2.wrapping_sub(d1) as f64 / 25.0
}

fn flowing_update_similarity() -> f64 {
    similarity(10 * 10, 12 * 12)
}

fn grid_x(block: i32) -> i32 {
    block >> 4
}

fn grid_z(block: i32) -> i32 {
    block >> 4
}

fn grid_y(block: i32) -> i32 {
    block.div_euclid(12)
}

fn from_grid(grid: i32, offset: i32) -> i32 {
    (grid << 4) + offset
}

impl BlockStates {
    /// Имя состояния или пустая строка для неизвестного номера (для хэшей в тестах).
    pub fn name_or_empty(&self, id: BlockId) -> &str {
        if (id as usize) < self.reg.state_count() {
            self.reg.name(id)
        } else {
            ""
        }
    }
}
