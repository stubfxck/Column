//! Кубические сплайны (`specs/density-functions.md`, п. 3). Всё в f32, как в ванили.

use crate::jmath::{max_f32, min_f32};

pub type CoordId = u32;

#[derive(Debug, Clone)]
pub enum Spline {
    Constant(f32),
    Multipoint(Box<Multipoint>),
}

#[derive(Debug, Clone)]
pub struct Multipoint {
    pub coordinate: CoordId,
    locations: Vec<f32>,
    values: Vec<Spline>,
    derivatives: Vec<f32>,
    min: f32,
    max: f32,
}

fn lerp(t: f32, p0: f32, p1: f32) -> f32 {
    p0 + t * (p1 - p0)
}

fn linear_extend(
    input: f32,
    locations: &[f32],
    value: f32,
    derivatives: &[f32],
    index: usize,
) -> f32 {
    let d = derivatives[index];
    if d == 0.0 {
        value
    } else {
        value + d * (input - locations[index])
    }
}

/// `Mth.binarySearch(0, len, i -> input < locations[i])`.
fn first_greater(locations: &[f32], input: f32) -> usize {
    let (mut from, mut len) = (0usize, locations.len());
    while len > 0 {
        let half = len / 2;
        let middle = from + half;
        if input < locations[middle] {
            len = half;
        } else {
            from = middle + 1;
            len -= half + 1;
        }
    }
    from
}

impl Spline {
    pub fn min_value(&self) -> f32 {
        match self {
            Spline::Constant(v) => *v,
            Spline::Multipoint(m) => m.min,
        }
    }

    pub fn max_value(&self) -> f32 {
        match self {
            Spline::Constant(v) => *v,
            Spline::Multipoint(m) => m.max,
        }
    }

    /// Значение в точке; `coord` вычисляет координату по идентификатору.
    pub fn sample(&self, coord: &mut impl FnMut(CoordId) -> f32) -> f32 {
        match self {
            Spline::Constant(v) => *v,
            Spline::Multipoint(m) => m.sample(coord),
        }
    }
}

impl Multipoint {
    /// `min_input`/`max_input` — границы функции-координаты в f32.
    pub fn new(
        coordinate: CoordId,
        min_input: f32,
        max_input: f32,
        locations: Vec<f32>,
        values: Vec<Spline>,
        derivatives: Vec<f32>,
    ) -> Result<Self, String> {
        if locations.len() != values.len() || locations.len() != derivatives.len() {
            return Err("длины locations, values и derivatives должны совпадать".into());
        }
        if locations.is_empty() {
            return Err("сплайн без точек".into());
        }
        let last = locations.len() - 1;
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        if min_input < locations[0] {
            let e1 = linear_extend(
                min_input,
                &locations,
                values[0].min_value(),
                &derivatives,
                0,
            );
            let e2 = linear_extend(
                min_input,
                &locations,
                values[0].max_value(),
                &derivatives,
                0,
            );
            min = min_f32(min, min_f32(e1, e2));
            max = max_f32(max, max_f32(e1, e2));
        }
        if max_input > locations[last] {
            let e1 = linear_extend(
                max_input,
                &locations,
                values[last].min_value(),
                &derivatives,
                last,
            );
            let e2 = linear_extend(
                max_input,
                &locations,
                values[last].max_value(),
                &derivatives,
                last,
            );
            min = min_f32(min, min_f32(e1, e2));
            max = max_f32(max, max_f32(e1, e2));
        }
        for v in &values {
            min = min_f32(min, v.min_value());
            max = max_f32(max, v.max_value());
        }
        for i in 0..last {
            let x_diff = locations[i + 1] - locations[i];
            let (min1, max1) = (values[i].min_value(), values[i].max_value());
            let (min2, max2) = (values[i + 1].min_value(), values[i + 1].max_value());
            let (d1, d2) = (derivatives[i], derivatives[i + 1]);
            if d1 != 0.0 || d2 != 0.0 {
                let p1 = d1 * x_diff;
                let p2 = d2 * x_diff;
                let min_lerp1 = min_f32(min1, min2);
                let max_lerp1 = max_f32(max1, max2);
                let min_a = p1 - max2 + min1;
                let max_a = p1 - min2 + max1;
                let min_b = -p2 + min2 - max1;
                let max_b = -p2 + max2 - min1;
                let min_lerp2 = min_f32(min_a, min_b);
                let max_lerp2 = max_f32(max_a, max_b);
                min = min_f32(min, min_lerp1 + 0.25 * min_lerp2);
                max = max_f32(max, max_lerp1 + 0.25 * max_lerp2);
            }
        }
        Ok(Self {
            coordinate,
            locations,
            values,
            derivatives,
            min,
            max,
        })
    }

    fn sample(&self, coord: &mut impl FnMut(CoordId) -> f32) -> f32 {
        let input = coord(self.coordinate);
        let start = first_greater(&self.locations, input) as isize - 1;
        let last = self.locations.len() - 1;
        if start < 0 {
            let v = self.values[0].sample(coord);
            return linear_extend(input, &self.locations, v, &self.derivatives, 0);
        }
        let start = start as usize;
        if start == last {
            let v = self.values[last].sample(coord);
            return linear_extend(input, &self.locations, v, &self.derivatives, last);
        }
        let x1 = self.locations[start];
        let x2 = self.locations[start + 1];
        let t = (input - x1) / (x2 - x1);
        let d1 = self.derivatives[start];
        let d2 = self.derivatives[start + 1];
        let y1 = self.values[start].sample(coord);
        let y2 = self.values[start + 1].sample(coord);
        let a = d1 * (x2 - x1) - (y2 - y1);
        let b = -d2 * (x2 - x1) + (y2 - y1);
        lerp(t, y1, y2) + t * (1.0 - t) * lerp(t, a, b)
    }
}

impl Spline {
    /// Все функции-координаты сплайна (включая вложенные).
    pub fn coordinates(&self, out: &mut Vec<CoordId>) {
        if let Spline::Multipoint(m) = self {
            out.push(m.coordinate);
            for v in &m.values {
                v.coordinates(out);
            }
        }
    }
}
