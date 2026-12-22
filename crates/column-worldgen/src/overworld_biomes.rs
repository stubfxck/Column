//! Таблица климатических параметров биомов Overworld и Нижнего мира (`specs/biomes.md`).
//!
//! Порядок записей важен: он определяет форму дерева поиска и выбор при равных расстояниях.

use crate::climate::{Parameter, ParameterPoint};

type P = Parameter;
type Entry = (ParameterPoint, &'static str);

fn span(a: f32, b: f32) -> P {
    P::span(a, b)
}

fn between(a: P, b: P) -> P {
    P::between(a, b)
}

struct Builder {
    full: P,
    temperatures: [P; 5],
    humidities: [P; 5],
    erosions: [P; 7],
    frozen: P,
    unfrozen: P,
    mushroom_fields: P,
    deep_ocean: P,
    ocean: P,
    coast: P,
    inland: P,
    near_inland: P,
    mid_inland: P,
    far_inland: P,
    out: Vec<Entry>,
}

const OCEANS: [[&str; 5]; 2] = [
    [
        "deep_frozen_ocean",
        "deep_cold_ocean",
        "deep_ocean",
        "deep_lukewarm_ocean",
        "warm_ocean",
    ],
    [
        "frozen_ocean",
        "cold_ocean",
        "ocean",
        "lukewarm_ocean",
        "warm_ocean",
    ],
];

const MIDDLE: [[&str; 5]; 5] = [
    [
        "snowy_plains",
        "snowy_plains",
        "snowy_plains",
        "snowy_taiga",
        "taiga",
    ],
    [
        "plains",
        "plains",
        "forest",
        "taiga",
        "old_growth_spruce_taiga",
    ],
    [
        "flower_forest",
        "plains",
        "forest",
        "birch_forest",
        "dark_forest",
    ],
    ["savanna", "savanna", "forest", "jungle", "jungle"],
    ["desert", "desert", "desert", "desert", "desert"],
];

const MIDDLE_VARIANT: [[Option<&str>; 5]; 5] = [
    [Some("ice_spikes"), None, Some("snowy_taiga"), None, None],
    [None, None, None, None, Some("old_growth_pine_taiga")],
    [
        Some("sunflower_plains"),
        None,
        None,
        Some("old_growth_birch_forest"),
        None,
    ],
    [
        None,
        None,
        Some("plains"),
        Some("sparse_jungle"),
        Some("bamboo_jungle"),
    ],
    [None, None, None, None, None],
];

const PLATEAU: [[&str; 5]; 5] = [
    [
        "snowy_plains",
        "snowy_plains",
        "snowy_plains",
        "snowy_taiga",
        "snowy_taiga",
    ],
    [
        "meadow",
        "meadow",
        "forest",
        "taiga",
        "old_growth_spruce_taiga",
    ],
    ["meadow", "meadow", "meadow", "meadow", "pale_garden"],
    [
        "savanna_plateau",
        "savanna_plateau",
        "forest",
        "forest",
        "jungle",
    ],
    [
        "badlands",
        "badlands",
        "badlands",
        "wooded_badlands",
        "wooded_badlands",
    ],
];

const PLATEAU_VARIANT: [[Option<&str>; 5]; 5] = [
    [Some("ice_spikes"), None, None, None, None],
    [
        Some("cherry_grove"),
        None,
        Some("meadow"),
        Some("meadow"),
        Some("old_growth_pine_taiga"),
    ],
    [
        Some("cherry_grove"),
        Some("cherry_grove"),
        Some("forest"),
        Some("birch_forest"),
        None,
    ],
    [None, None, None, None, None],
    [
        Some("eroded_badlands"),
        Some("eroded_badlands"),
        None,
        None,
        None,
    ],
];

const SHATTERED: [[Option<&str>; 5]; 5] = [
    [
        Some("windswept_gravelly_hills"),
        Some("windswept_gravelly_hills"),
        Some("windswept_hills"),
        Some("windswept_forest"),
        Some("windswept_forest"),
    ],
    [
        Some("windswept_gravelly_hills"),
        Some("windswept_gravelly_hills"),
        Some("windswept_hills"),
        Some("windswept_forest"),
        Some("windswept_forest"),
    ],
    [
        Some("windswept_hills"),
        Some("windswept_hills"),
        Some("windswept_hills"),
        Some("windswept_forest"),
        Some("windswept_forest"),
    ],
    [None; 5],
    [None; 5],
];

impl Builder {
    fn new() -> Self {
        let temperatures = [
            span(-1.0, -0.45),
            span(-0.45, -0.15),
            span(-0.15, 0.2),
            span(0.2, 0.55),
            span(0.55, 1.0),
        ];
        let humidities = [
            span(-1.0, -0.35),
            span(-0.35, -0.1),
            span(-0.1, 0.1),
            span(0.1, 0.3),
            span(0.3, 1.0),
        ];
        let erosions = [
            span(-1.0, -0.78),
            span(-0.78, -0.375),
            span(-0.375, -0.2225),
            span(-0.2225, 0.05),
            span(0.05, 0.45),
            span(0.45, 0.55),
            span(0.55, 1.0),
        ];
        Self {
            full: span(-1.0, 1.0),
            frozen: temperatures[0],
            unfrozen: between(temperatures[1], temperatures[4]),
            temperatures,
            humidities,
            erosions,
            mushroom_fields: span(-1.2, -1.05),
            deep_ocean: span(-1.05, -0.455),
            ocean: span(-0.455, -0.19),
            coast: span(-0.19, -0.11),
            inland: span(-0.11, 0.55),
            near_inland: span(-0.11, 0.03),
            mid_inland: span(0.03, 0.3),
            far_inland: span(0.3, 1.0),
            out: Vec::new(),
        }
    }

    /// Поверхностный биом: две записи по глубине (0 и 1).
    fn surface(&mut self, t: P, h: P, c: P, e: P, w: P, biome: &'static str) {
        for depth in [0.0, 1.0] {
            self.out.push((
                ParameterPoint::new(t, h, c, e, P::point(depth), w, 0.0),
                biome,
            ));
        }
    }

    fn underground(&mut self, t: P, h: P, c: P, e: P, w: P, biome: &'static str) {
        self.out.push((
            ParameterPoint::new(t, h, c, e, span(0.2, 0.9), w, 0.0),
            biome,
        ));
    }

    fn bottom(&mut self, t: P, h: P, c: P, e: P, w: P, biome: &'static str) {
        self.out.push((
            ParameterPoint::new(t, h, c, e, P::point(1.1), w, 0.0),
            biome,
        ));
    }

    // ---- выбор биома по индексам --------------------------------------------

    fn middle(&self, t: usize, h: usize, w: P) -> &'static str {
        if w.max < 0 {
            return MIDDLE[t][h];
        }
        MIDDLE_VARIANT[t][h].unwrap_or(MIDDLE[t][h])
    }

    fn middle_or_badlands_if_hot(&self, t: usize, h: usize, w: P) -> &'static str {
        if t == 4 {
            self.badlands(h, w)
        } else {
            self.middle(t, h, w)
        }
    }

    fn middle_or_badlands_if_hot_or_slope_if_cold(&self, t: usize, h: usize, w: P) -> &'static str {
        if t == 0 {
            self.slope(t, h, w)
        } else {
            self.middle_or_badlands_if_hot(t, h, w)
        }
    }

    fn maybe_windswept_savanna(
        &self,
        t: usize,
        h: usize,
        w: P,
        under: &'static str,
    ) -> &'static str {
        if t > 1 && h < 4 && w.max >= 0 {
            "windswept_savanna"
        } else {
            under
        }
    }

    fn shattered_coast(&self, t: usize, h: usize, w: P) -> &'static str {
        let beach_or_middle = if w.max >= 0 {
            self.middle(t, h, w)
        } else {
            self.beach(t)
        };
        self.maybe_windswept_savanna(t, h, w, beach_or_middle)
    }

    fn beach(&self, t: usize) -> &'static str {
        match t {
            0 => "snowy_beach",
            4 => "desert",
            _ => "beach",
        }
    }

    fn badlands(&self, h: usize, w: P) -> &'static str {
        if h < 2 {
            if w.max < 0 {
                "badlands"
            } else {
                "eroded_badlands"
            }
        } else if h < 3 {
            "badlands"
        } else {
            "wooded_badlands"
        }
    }

    fn plateau(&self, t: usize, h: usize, w: P) -> &'static str {
        if w.max >= 0 {
            if let Some(v) = PLATEAU_VARIANT[t][h] {
                return v;
            }
        }
        PLATEAU[t][h]
    }

    fn peak(&self, t: usize, h: usize, w: P) -> &'static str {
        if t <= 2 {
            if w.max < 0 {
                "jagged_peaks"
            } else {
                "frozen_peaks"
            }
        } else if t == 3 {
            "stony_peaks"
        } else {
            self.badlands(h, w)
        }
    }

    fn slope(&self, t: usize, h: usize, w: P) -> &'static str {
        if t >= 3 {
            self.plateau(t, h, w)
        } else if h <= 1 {
            "snowy_slopes"
        } else {
            "grove"
        }
    }

    fn shattered(&self, t: usize, h: usize, w: P) -> &'static str {
        SHATTERED[t][h].unwrap_or_else(|| self.middle(t, h, w))
    }

    // ---- слои -----------------------------------------------------------------

    fn off_coast(&mut self) {
        let full = self.full;
        self.surface(
            full,
            full,
            self.mushroom_fields,
            full,
            full,
            "mushroom_fields",
        );
        for t in 0..5 {
            let temp = self.temperatures[t];
            self.surface(temp, full, self.deep_ocean, full, full, OCEANS[0][t]);
            self.surface(temp, full, self.ocean, full, full, OCEANS[1][t]);
        }
    }

    fn inland(&mut self) {
        self.mid_slice(span(-1.0, -0.93333334));
        self.high_slice(span(-0.93333334, -0.7666667));
        self.peaks(span(-0.7666667, -0.56666666));
        self.high_slice(span(-0.56666666, -0.4));
        self.mid_slice(span(-0.4, -0.26666668));
        self.low_slice(span(-0.26666668, -0.05));
        self.valleys(span(-0.05, 0.05));
        self.low_slice(span(0.05, 0.26666668));
        self.mid_slice(span(0.26666668, 0.4));
        self.high_slice(span(0.4, 0.56666666));
        self.peaks(span(0.56666666, 0.7666667));
        self.high_slice(span(0.7666667, 0.93333334));
        self.mid_slice(span(0.93333334, 1.0));
    }

    fn peaks(&mut self, w: P) {
        let (coast, near, mid, far) = (
            self.coast,
            self.near_inland,
            self.mid_inland,
            self.far_inland,
        );
        let e = self.erosions;
        for t in 0..5 {
            let temp = self.temperatures[t];
            for h in 0..5 {
                let hum = self.humidities[h];
                let middle = self.middle(t, h, w);
                let middle_hot = self.middle_or_badlands_if_hot(t, h, w);
                let middle_hot_slope = self.middle_or_badlands_if_hot_or_slope_if_cold(t, h, w);
                let plateau = self.plateau(t, h, w);
                let shattered = self.shattered(t, h, w);
                let shattered_savanna = self.maybe_windswept_savanna(t, h, w, shattered);
                let peak = self.peak(t, h, w);
                self.surface(temp, hum, between(coast, far), e[0], w, peak);
                self.surface(temp, hum, between(coast, near), e[1], w, middle_hot_slope);
                self.surface(temp, hum, between(mid, far), e[1], w, peak);
                self.surface(
                    temp,
                    hum,
                    between(coast, near),
                    between(e[2], e[3]),
                    w,
                    middle,
                );
                self.surface(temp, hum, between(mid, far), e[2], w, plateau);
                self.surface(temp, hum, mid, e[3], w, middle_hot);
                self.surface(temp, hum, far, e[3], w, plateau);
                self.surface(temp, hum, between(coast, far), e[4], w, middle);
                self.surface(temp, hum, between(coast, near), e[5], w, shattered_savanna);
                self.surface(temp, hum, between(mid, far), e[5], w, shattered);
                self.surface(temp, hum, between(coast, far), e[6], w, middle);
            }
        }
    }

    fn high_slice(&mut self, w: P) {
        let (coast, near, mid, far) = (
            self.coast,
            self.near_inland,
            self.mid_inland,
            self.far_inland,
        );
        let e = self.erosions;
        for t in 0..5 {
            let temp = self.temperatures[t];
            for h in 0..5 {
                let hum = self.humidities[h];
                let middle = self.middle(t, h, w);
                let middle_hot = self.middle_or_badlands_if_hot(t, h, w);
                let middle_hot_slope = self.middle_or_badlands_if_hot_or_slope_if_cold(t, h, w);
                let plateau = self.plateau(t, h, w);
                let shattered = self.shattered(t, h, w);
                let middle_savanna = self.maybe_windswept_savanna(t, h, w, middle);
                let slope = self.slope(t, h, w);
                let peak = self.peak(t, h, w);
                self.surface(temp, hum, coast, between(e[0], e[1]), w, middle);
                self.surface(temp, hum, near, e[0], w, slope);
                self.surface(temp, hum, between(mid, far), e[0], w, peak);
                self.surface(temp, hum, near, e[1], w, middle_hot_slope);
                self.surface(temp, hum, between(mid, far), e[1], w, slope);
                self.surface(
                    temp,
                    hum,
                    between(coast, near),
                    between(e[2], e[3]),
                    w,
                    middle,
                );
                self.surface(temp, hum, between(mid, far), e[2], w, plateau);
                self.surface(temp, hum, mid, e[3], w, middle_hot);
                self.surface(temp, hum, far, e[3], w, plateau);
                self.surface(temp, hum, between(coast, far), e[4], w, middle);
                self.surface(temp, hum, between(coast, near), e[5], w, middle_savanna);
                self.surface(temp, hum, between(mid, far), e[5], w, shattered);
                self.surface(temp, hum, between(coast, far), e[6], w, middle);
            }
        }
    }

    /// Общее начало средних и низких срезов: каменистый берег, болота.
    fn shore_and_swamps(&mut self, w: P) {
        let full = self.full;
        let e = self.erosions;
        let t = self.temperatures;
        self.surface(
            full,
            full,
            self.coast,
            between(e[0], e[2]),
            w,
            "stony_shore",
        );
        self.surface(
            between(t[1], t[2]),
            full,
            between(self.near_inland, self.far_inland),
            e[6],
            w,
            "swamp",
        );
        self.surface(
            between(t[3], t[4]),
            full,
            between(self.near_inland, self.far_inland),
            e[6],
            w,
            "mangrove_swamp",
        );
    }

    fn mid_slice(&mut self, w: P) {
        self.shore_and_swamps(w);
        let (coast, near, mid, far) = (
            self.coast,
            self.near_inland,
            self.mid_inland,
            self.far_inland,
        );
        let e = self.erosions;
        for t in 0..5 {
            let temp = self.temperatures[t];
            for h in 0..5 {
                let hum = self.humidities[h];
                let middle = self.middle(t, h, w);
                let middle_hot = self.middle_or_badlands_if_hot(t, h, w);
                let middle_hot_slope = self.middle_or_badlands_if_hot_or_slope_if_cold(t, h, w);
                let shattered = self.shattered(t, h, w);
                let plateau = self.plateau(t, h, w);
                let beach = self.beach(t);
                let middle_savanna = self.maybe_windswept_savanna(t, h, w, middle);
                let shattered_coast = self.shattered_coast(t, h, w);
                let slope = self.slope(t, h, w);
                self.surface(temp, hum, between(near, far), e[0], w, slope);
                self.surface(temp, hum, between(near, mid), e[1], w, middle_hot_slope);
                self.surface(
                    temp,
                    hum,
                    far,
                    e[1],
                    w,
                    if t == 0 { slope } else { plateau },
                );
                self.surface(temp, hum, near, e[2], w, middle);
                self.surface(temp, hum, mid, e[2], w, middle_hot);
                self.surface(temp, hum, far, e[2], w, plateau);
                self.surface(temp, hum, between(coast, near), e[3], w, middle);
                self.surface(temp, hum, between(mid, far), e[3], w, middle_hot);
                if w.max < 0 {
                    self.surface(temp, hum, coast, e[4], w, beach);
                    self.surface(temp, hum, between(near, far), e[4], w, middle);
                } else {
                    self.surface(temp, hum, between(coast, far), e[4], w, middle);
                }
                self.surface(temp, hum, coast, e[5], w, shattered_coast);
                self.surface(temp, hum, near, e[5], w, middle_savanna);
                self.surface(temp, hum, between(mid, far), e[5], w, shattered);
                if w.max < 0 {
                    self.surface(temp, hum, coast, e[6], w, beach);
                } else {
                    self.surface(temp, hum, coast, e[6], w, middle);
                }
                if t == 0 {
                    self.surface(temp, hum, between(near, far), e[6], w, middle);
                }
            }
        }
    }

    fn low_slice(&mut self, w: P) {
        self.shore_and_swamps(w);
        let (coast, near, mid, far) = (
            self.coast,
            self.near_inland,
            self.mid_inland,
            self.far_inland,
        );
        let e = self.erosions;
        for t in 0..5 {
            let temp = self.temperatures[t];
            for h in 0..5 {
                let hum = self.humidities[h];
                let middle = self.middle(t, h, w);
                let middle_hot = self.middle_or_badlands_if_hot(t, h, w);
                let middle_hot_slope = self.middle_or_badlands_if_hot_or_slope_if_cold(t, h, w);
                let beach = self.beach(t);
                let middle_savanna = self.maybe_windswept_savanna(t, h, w, middle);
                let shattered_coast = self.shattered_coast(t, h, w);
                self.surface(temp, hum, near, between(e[0], e[1]), w, middle_hot);
                self.surface(
                    temp,
                    hum,
                    between(mid, far),
                    between(e[0], e[1]),
                    w,
                    middle_hot_slope,
                );
                self.surface(temp, hum, near, between(e[2], e[3]), w, middle);
                self.surface(
                    temp,
                    hum,
                    between(mid, far),
                    between(e[2], e[3]),
                    w,
                    middle_hot,
                );
                self.surface(temp, hum, coast, between(e[3], e[4]), w, beach);
                self.surface(temp, hum, between(near, far), e[4], w, middle);
                self.surface(temp, hum, coast, e[5], w, shattered_coast);
                self.surface(temp, hum, near, e[5], w, middle_savanna);
                self.surface(temp, hum, between(mid, far), e[5], w, middle);
                self.surface(temp, hum, coast, e[6], w, beach);
                if t == 0 {
                    self.surface(temp, hum, between(near, far), e[6], w, middle);
                }
            }
        }
    }

    fn valleys(&mut self, w: P) {
        let full = self.full;
        let (coast, near, mid, far, inland) = (
            self.coast,
            self.near_inland,
            self.mid_inland,
            self.far_inland,
            self.inland,
        );
        let e = self.erosions;
        let t = self.temperatures;
        let (frozen, unfrozen) = (self.frozen, self.unfrozen);
        let cold_edge = if w.max < 0 {
            "stony_shore"
        } else {
            "frozen_river"
        };
        let warm_edge = if w.max < 0 { "stony_shore" } else { "river" };
        self.surface(frozen, full, coast, between(e[0], e[1]), w, cold_edge);
        self.surface(unfrozen, full, coast, between(e[0], e[1]), w, warm_edge);
        self.surface(frozen, full, near, between(e[0], e[1]), w, "frozen_river");
        self.surface(unfrozen, full, near, between(e[0], e[1]), w, "river");
        self.surface(
            frozen,
            full,
            between(coast, far),
            between(e[2], e[5]),
            w,
            "frozen_river",
        );
        self.surface(
            unfrozen,
            full,
            between(coast, far),
            between(e[2], e[5]),
            w,
            "river",
        );
        self.surface(frozen, full, coast, e[6], w, "frozen_river");
        self.surface(unfrozen, full, coast, e[6], w, "river");
        self.surface(
            between(t[1], t[2]),
            full,
            between(inland, far),
            e[6],
            w,
            "swamp",
        );
        self.surface(
            between(t[3], t[4]),
            full,
            between(inland, far),
            e[6],
            w,
            "mangrove_swamp",
        );
        self.surface(frozen, full, between(inland, far), e[6], w, "frozen_river");
        for ti in 0..5 {
            let temp = self.temperatures[ti];
            for h in 0..5 {
                let hum = self.humidities[h];
                let middle_hot = self.middle_or_badlands_if_hot(ti, h, w);
                self.surface(
                    temp,
                    hum,
                    between(mid, far),
                    between(e[0], e[1]),
                    w,
                    middle_hot,
                );
            }
        }
    }

    fn underground_biomes(&mut self) {
        let full = self.full;
        let e = self.erosions;
        self.underground(full, full, span(0.8, 1.0), full, full, "dripstone_caves");
        self.underground(full, span(0.7, 1.0), full, full, full, "lush_caves");
        self.underground(
            full,
            full,
            between(self.coast, self.inland),
            between(e[5], e[6]),
            span(-1.1, -0.85),
            "sulfur_caves",
        );
        self.bottom(full, full, full, between(e[0], e[1]), full, "deep_dark");
    }
}

/// Список биомов Overworld в порядке ванили.
pub fn overworld() -> Vec<Entry> {
    let mut b = Builder::new();
    b.off_coast();
    b.inland();
    b.underground_biomes();
    b.out
}

/// Биомы Энда в порядке `TheEndBiomeSource.collectPossibleBiomes` (параметры не используются: выбор по острову).
pub fn the_end() -> Vec<Entry> {
    let z = P::point(0.0);
    [
        "the_end",
        "end_highlands",
        "end_midlands",
        "small_end_islands",
        "end_barrens",
    ]
    .into_iter()
    .map(|name| (ParameterPoint::new(z, z, z, z, z, z, 0.0), name))
    .collect()
}

/// Список биомов Нижнего мира.
pub fn nether() -> Vec<Entry> {
    let p = |t: f32, h: f32, o: f32, name: &'static str| {
        let z = P::point(0.0);
        (
            ParameterPoint::new(P::point(t), P::point(h), z, z, z, z, o),
            name,
        )
    };
    vec![
        p(0.0, 0.0, 0.0, "nether_wastes"),
        p(0.0, -0.5, 0.0, "soul_sand_valley"),
        p(0.4, 0.0, 0.0, "crimson_forest"),
        p(0.0, 0.5, 0.375, "warped_forest"),
        p(-0.5, 0.0, 0.175, "basalt_deltas"),
    ]
}
