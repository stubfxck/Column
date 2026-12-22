//! Коллизия состояний блоков (`derived/collision.txt`): коробки в долях блока. У бамбука и
//! натеков ваниль сдвигает форму по горизонтали в зависимости от места.

use std::borrow::Cow;

use crate::blocks::StateId;
use crate::random::get_seed;

pub struct Collision {
    boxes: Vec<Vec<[f64; 6]>>,
    /// Наибольший сдвиг состояния по горизонтали, у неподвижных форм ноль.
    shift: Vec<f32>,
}

impl Collision {
    /// Строка на состояние: по шесть чисел на коробку в шестнадцатых долях блока, у сдвигаемых
    /// форм впереди `@` и наибольший сдвиг в долях блока.
    pub fn parse(text: &str, states: usize) -> Result<Self, String> {
        let mut boxes = Vec::with_capacity(states);
        let mut shift = Vec::with_capacity(states);
        for line in text.lines() {
            let bad = || format!("collision.txt: {line}");
            let mut values = line.split_ascii_whitespace().peekable();
            let marked = values.next_if(|v| v.starts_with('@'));
            shift.push(match marked {
                Some(mark) => mark[1..].parse().map_err(|_| bad())?,
                None => 0.0,
            });
            let numbers: Vec<f64> = values
                .map(|v| v.parse::<f64>().map(|v| v / 16.0))
                .collect::<Result<_, _>>()
                .map_err(|_| bad())?;
            let (six, rest) = numbers.as_chunks::<6>();
            if !rest.is_empty() {
                return Err(bad());
            }
            boxes.push(six.to_vec());
        }
        if boxes.len() != states {
            return Err("collision.txt не от этой версии, перезапустите оракул flags".into());
        }
        Ok(Self { boxes, shift })
    }

    /// Зависит ли форма от места.
    pub fn is_shifted(&self, state: StateId) -> bool {
        self.shift[state as usize] > 0.0
    }

    /// Коробки `[x0, y0, z0, x1, y1, z1]` состояния в клетке `pos`, от угла клетки.
    pub fn boxes(&self, state: StateId, pos: (i32, i32, i32)) -> Cow<'_, [[f64; 6]]> {
        let boxes = &self.boxes[state as usize];
        let max = f64::from(self.shift[state as usize]);
        if max == 0.0 {
            return Cow::Borrowed(boxes);
        }
        // `BlockBehaviour.OffsetType.XZ`: сдвиг из зерна столбца
        let seed = get_seed(pos.0, 0, pos.2);
        let along = |bits: i64| {
            let part = f64::from((bits & 15) as f32 / 15.0);
            ((part - 0.5) * 0.5).clamp(-max, max)
        };
        let (dx, dz) = (along(seed), along(seed >> 8));
        let shifted = boxes
            .iter()
            .map(|b| [b[0] + dx, b[1], b[2] + dz, b[3] + dx, b[4], b[5] + dz]);
        Cow::Owned(shifted.collect())
    }
}

/// Покрывают ли прямоугольники `[u0, v0, u1, v1]` весь прямоугольник `area`.
pub fn covered(rects: &[[f64; 4]], area: [f64; 4]) -> bool {
    let cuts = |i: usize| {
        let (from, to) = (area[i], area[i + 2]);
        let mut cuts = vec![from, to];
        let edges = rects.iter().flat_map(|r| [r[i], r[i + 2]]);
        cuts.extend(edges.filter(|&c| c > from && c < to));
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-7);
        cuts
    };
    let (us, vs) = (cuts(0), cuts(1));
    us.windows(2).all(|u| {
        vs.windows(2).all(|v| {
            let (x, y) = ((u[0] + u[1]) / 2.0, (v[0] + v[1]) / 2.0);
            rects
                .iter()
                .any(|r| r[0] < x && x < r[2] && r[1] < y && y < r[3])
        })
    })
}
