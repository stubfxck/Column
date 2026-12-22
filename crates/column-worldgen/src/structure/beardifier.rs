//! Подгонка рельефа под структуры (`Beardifier`): добавка к плотности вокруг частей построек.
//!
//! Добавка считается из частей структур, чьи ограничивающие объемы лежат не дальше 12 блоков
//! от чанка; для деревень и аванпостов вклад дает и каждое соединение jigsaw.

use std::sync::{Arc, OnceLock};

use super::bbox::BoundingBox;
use super::generate::Start;
use super::jigsaw::Projection;
use super::piece::PieceData;

const KERNEL_RADIUS: i32 = 12;
const KERNEL_SIZE: i32 = 24;

/// `TerrainAdjustment` без варианта `none` (такие структуры в расчет не входят).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjustment {
    None,
    Bury,
    BeardThin,
    BeardBox,
    Encapsulate,
}

impl Adjustment {
    pub fn parse(name: &str) -> Self {
        match name {
            "bury" => Self::Bury,
            "beard_thin" => Self::BeardThin,
            "beard_box" => Self::BeardBox,
            "encapsulate" => Self::Encapsulate,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone)]
struct Rigid {
    bbox: BoundingBox,
    adjustment: Adjustment,
    ground_level_delta: i32,
}

#[derive(Debug, Clone)]
struct JunctionPoint {
    x: i32,
    ground_y: i32,
    z: i32,
}

/// Ядро бороды: 24x24x24 значений `float`, индекс `(zi * 24 + xi) * 24 + yi`.
fn kernel() -> &'static [f32] {
    static KERNEL: OnceLock<Vec<f32>> = OnceLock::new();
    KERNEL.get_or_init(|| {
        let mut k = vec![0f32; (KERNEL_SIZE * KERNEL_SIZE * KERNEL_SIZE) as usize];
        for zi in 0..KERNEL_SIZE {
            for xi in 0..KERNEL_SIZE {
                for yi in 0..KERNEL_SIZE {
                    let dx = (xi - KERNEL_RADIUS) as f64;
                    let dy = (yi - KERNEL_RADIUS) as f64 + 0.5;
                    let dz = (zi - KERNEL_RADIUS) as f64;
                    let distance_sqr = dx * dx + dy * dy + dz * dz;
                    k[((zi * KERNEL_SIZE + xi) * KERNEL_SIZE + yi) as usize] =
                        std::f64::consts::E.powf(-distance_sqr / 16.0) as f32;
                }
            }
        }
        k
    })
}

/// `Mth.fastInvSqrt` для `double`.
fn fast_inv_sqrt(x: f64) -> f64 {
    let half = 0.5 * x;
    let i = x.to_bits() as i64;
    let i = 6910469410427058090i64.wrapping_sub(i >> 1);
    let y = f64::from_bits(i as u64);
    y * (1.5 - half * y * y)
}

fn in_kernel(i: i32) -> bool {
    (0..KERNEL_SIZE).contains(&i)
}

fn beard_contribution(dx: i32, dy: i32, dz: i32, y_to_ground: i32) -> f64 {
    let (xi, yi, zi) = (dx + KERNEL_RADIUS, dy + KERNEL_RADIUS, dz + KERNEL_RADIUS);
    if in_kernel(xi) && in_kernel(yi) && in_kernel(zi) {
        let dy_offset = y_to_ground as f64 + 0.5;
        let (fx, fz) = (dx as f64, dz as f64);
        let distance_sqr = fx * fx + dy_offset * dy_offset + fz * fz;
        let value = -dy_offset * fast_inv_sqrt(distance_sqr / 2.0) / 2.0;
        value * kernel()[((zi * KERNEL_SIZE + xi) * KERNEL_SIZE + yi) as usize] as f64
    } else {
        0.0
    }
}

/// `Mth.clampedMap(length, 0, 6, 1, 0)`.
fn bury_contribution(dx: f64, dy: f64, dz: f64) -> f64 {
    let distance = (dx * dx + dy * dy + dz * dz).sqrt();
    let t = (distance - 0.0) / (6.0 - 0.0);
    let t = t.clamp(0.0, 1.0);
    1.0 + t * (0.0 - 1.0)
}

/// Добавка к плотности для одного чанка.
#[derive(Debug, Clone, Default)]
pub struct Beardifier {
    pieces: Vec<Rigid>,
    junctions: Vec<JunctionPoint>,
    affected: Option<BoundingBox>,
}

impl Beardifier {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.affected.is_none()
    }

    /// `Beardifier.forStructuresInChunk`: `starts` это старты, ссылающиеся на чанк, вместе с
    /// видом подгонки рельефа структуры.
    pub fn for_chunk(starts: &[(Arc<Start>, Adjustment)], chunk_x: i32, chunk_z: i32) -> Self {
        let min_x = chunk_x * 16;
        let min_z = chunk_z * 16;
        let mut pieces = Vec::new();
        let mut junctions = Vec::new();
        let mut any: Option<BoundingBox> = None;
        let include = |any: &mut Option<BoundingBox>, b: &BoundingBox| match any {
            Some(a) => a.encapsulate(b),
            None => *any = Some(*b),
        };
        for (start, adjustment) in starts {
            if *adjustment == Adjustment::None {
                continue;
            }
            for piece in &start.pieces {
                let b = &piece.bbox;
                // `isCloseToChunk(pos, 12)`.
                if !b.intersects_xz(
                    min_x - KERNEL_RADIUS,
                    min_z - KERNEL_RADIUS,
                    min_x + 15 + KERNEL_RADIUS,
                    min_z + 15 + KERNEL_RADIUS,
                ) {
                    continue;
                }
                match &piece.data {
                    PieceData::Jigsaw(j) => {
                        if j.element.projection() == Projection::Rigid {
                            pieces.push(Rigid {
                                bbox: *b,
                                adjustment: *adjustment,
                                ground_level_delta: j.ground_level_delta,
                            });
                            include(&mut any, b);
                        }
                        for junction in &j.junctions {
                            let (jx, jz) = (junction.source_x, junction.source_z);
                            if jx > min_x - KERNEL_RADIUS
                                && jz > min_z - KERNEL_RADIUS
                                && jx < min_x + 15 + KERNEL_RADIUS
                                && jz < min_z + 15 + KERNEL_RADIUS
                            {
                                junctions.push(JunctionPoint {
                                    x: jx,
                                    ground_y: junction.source_ground_y,
                                    z: jz,
                                });
                                let jb = BoundingBox::new(
                                    jx,
                                    junction.source_ground_y,
                                    jz,
                                    jx,
                                    junction.source_ground_y,
                                    jz,
                                );
                                include(&mut any, &jb);
                            }
                        }
                    }
                    _ => {
                        pieces.push(Rigid {
                            bbox: *b,
                            adjustment: *adjustment,
                            ground_level_delta: 0,
                        });
                        include(&mut any, b);
                    }
                }
            }
        }
        let affected = any.map(|a| a.inflated_by(24, 24, 24));
        if affected.is_none() {
            return Self::empty();
        }
        Self {
            pieces,
            junctions,
            affected,
        }
    }

    /// `Beardifier.compute` в точке блока.
    pub fn compute(&self, x: i32, y: i32, z: i32) -> f64 {
        let Some(affected) = &self.affected else {
            return 0.0;
        };
        if !affected.is_inside(x, y, z) {
            return 0.0;
        }
        let mut noise = 0.0;
        for rigid in &self.pieces {
            let b = &rigid.bbox;
            let dx = 0.max((b.min_x - x).max(x - b.max_x));
            let dz = 0.max((b.min_z - z).max(z - b.max_z));
            let ground_y = b.min_y + rigid.ground_level_delta;
            let dy_to_ground = y - ground_y;
            let dy = match rigid.adjustment {
                Adjustment::None => 0,
                Adjustment::Bury | Adjustment::BeardThin => dy_to_ground,
                Adjustment::BeardBox => 0.max((ground_y - y).max(y - b.max_y)),
                Adjustment::Encapsulate => 0.max((b.min_y - y).max(y - b.max_y)),
            };
            noise += match rigid.adjustment {
                Adjustment::None => 0.0,
                Adjustment::Bury => bury_contribution(dx as f64, dy as f64 / 2.0, dz as f64),
                Adjustment::BeardThin | Adjustment::BeardBox => {
                    beard_contribution(dx, dy, dz, dy_to_ground) * 0.8
                }
                Adjustment::Encapsulate => {
                    bury_contribution(dx as f64 / 2.0, dy as f64 / 2.0, dz as f64 / 2.0) * 0.8
                }
            };
        }
        for j in &self.junctions {
            let (dx, dy, dz) = (x - j.x, y - j.ground_y, z - j.z);
            noise += beard_contribution(dx, dy, dz, dy) * 0.4;
        }
        noise
    }
}
