//! Граница мира измерения (`WorldBorder`): квадрат вокруг центра, который может плавно менять
//! размер. Пишется в `data/minecraft/world_border.dat` измерения.

use column_worldgen::nbt::Tag;

/// Имя записи в данных измерения.
pub const RECORD: &str = "world_border";

pub const MAX_SIZE: f64 = 59_999_968.0;
pub const MAX_CENTER: f64 = 29_999_984.0;
/// Дальше этого стен не бывает, где бы ни стоял центр.
const LIMIT: f64 = 29_999_984.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Lerp {
    from: f64,
    to: f64,
    total: i64,
    left: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorldBorder {
    center: [f64; 2],
    size: f64,
    lerp: Option<Lerp>,
    pub damage_per_block: f64,
    pub safe_zone: f64,
    pub warning_blocks: i32,
    pub warning_time: i32,
    /// Есть что записать на диск.
    pub changed: bool,
}

impl Default for WorldBorder {
    fn default() -> Self {
        Self {
            center: [0.0; 2],
            size: MAX_SIZE,
            lerp: None,
            damage_per_block: 0.2,
            safe_zone: 5.0,
            warning_blocks: 5,
            warning_time: 300,
            changed: false,
        }
    }
}

impl WorldBorder {
    pub fn load(data: Option<&Tag>) -> Self {
        let mut border = Self::default();
        let Some(data) = data else {
            return border;
        };
        let number = |name: &str, or: f64| match data.get(name) {
            Some(&Tag::Double(v)) => v,
            Some(&Tag::Long(v)) => v as f64,
            Some(&Tag::Int(v)) => f64::from(v),
            _ => or,
        };
        let center = |name: &str| number(name, 0.0).clamp(-MAX_CENTER, MAX_CENTER);
        border.center = [center("center_x"), center("center_z")];
        border.damage_per_block = number("damage_per_block", border.damage_per_block);
        border.safe_zone = number("safe_zone", border.safe_zone);
        border.warning_blocks = number("warning_blocks", 5.0) as i32;
        border.warning_time = number("warning_time", 300.0) as i32;
        border.size = number("size", MAX_SIZE);
        let time = number("lerp_time", 0.0) as i64;
        if time > 0 {
            let target = number("lerp_target", border.size);
            border.lerp(border.size, target, time);
            border.changed = false;
        }
        border
    }

    pub fn save(&self) -> Tag {
        let entries = [
            ("center_x", Tag::Double(self.center[0])),
            ("center_z", Tag::Double(self.center[1])),
            ("damage_per_block", Tag::Double(self.damage_per_block)),
            ("safe_zone", Tag::Double(self.safe_zone)),
            ("warning_blocks", Tag::Int(self.warning_blocks)),
            ("warning_time", Tag::Int(self.warning_time)),
            ("size", Tag::Double(self.size())),
            ("lerp_time", Tag::Long(self.lerp_time())),
            ("lerp_target", Tag::Double(self.target())),
        ];
        Tag::Compound(
            entries
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        )
    }

    pub fn center(&self) -> [f64; 2] {
        self.center
    }

    pub fn set_center(&mut self, x: f64, z: f64) {
        self.center = [x, z];
        self.changed = true;
    }

    /// Нынешняя сторона квадрата.
    pub fn size(&self) -> f64 {
        match self.lerp {
            Some(Lerp {
                from,
                to,
                total,
                left,
            }) => {
                let progress = (total - left) as f64 / total as f64;
                if progress < 1.0 {
                    from + progress * (to - from)
                } else {
                    to
                }
            }
            None => self.size,
        }
    }

    /// Сколько тиков осталось расти или сжиматься.
    pub fn lerp_time(&self) -> i64 {
        self.lerp.map_or(0, |lerp| lerp.left)
    }

    pub fn target(&self) -> f64 {
        self.lerp.map_or(self.size, |lerp| lerp.to)
    }

    pub fn set_size(&mut self, size: f64) {
        self.size = size;
        self.lerp = None;
        self.changed = true;
    }

    pub fn lerp(&mut self, from: f64, to: f64, ticks: i64) {
        if from == to {
            self.set_size(to);
            return;
        }
        self.size = from;
        self.lerp = Some(Lerp {
            from,
            to,
            total: ticks,
            left: ticks,
        });
        self.changed = true;
    }

    /// Шаг роста или сжатия за тик.
    pub fn tick(&mut self) {
        let Some(lerp) = &mut self.lerp else {
            return;
        };
        lerp.left -= 1;
        let (left, to) = (lerp.left, lerp.to);
        self.size = self.size();
        self.changed = true;
        if left <= 0 {
            self.size = to;
            self.lerp = None;
        }
    }

    /// Углы квадрата: меньший и больший, в порядке x, z.
    pub fn bounds(&self) -> ([f64; 2], [f64; 2]) {
        let half = self.size() / 2.0;
        let edge = |v: f64| v.clamp(-LIMIT, LIMIT);
        let [x, z] = self.center;
        (
            [edge(x - half), edge(z - half)],
            [edge(x + half), edge(z + half)],
        )
    }

    pub fn contains(&self, x: f64, z: f64) -> bool {
        let (min, max) = self.bounds();
        x >= min[0] && x < max[0] && z >= min[1] && z < max[1]
    }

    pub fn contains_block(&self, x: i32, z: i32) -> bool {
        self.contains(f64::from(x), f64::from(z))
    }

    /// Целиком ли коробка шириной `width` вокруг точки внутри стен.
    pub fn contains_box(&self, x: f64, z: f64, width: f64) -> bool {
        let half = width / 2.0;
        self.contains(x - half, z - half) && self.contains(x + half - 1.0e-5, z + half - 1.0e-5)
    }

    /// Расстояние до ближайшей стены; снаружи отрицательное.
    pub fn distance(&self, x: f64, z: f64) -> f64 {
        let (min, max) = self.bounds();
        (x - min[0])
            .min(max[0] - x)
            .min(z - min[1])
            .min(max[1] - z)
    }

    /// Урон в тик тому, кто стоит здесь дальше запаса снаружи.
    pub fn damage_at(&self, x: f64, z: f64, width: f64) -> Option<f32> {
        if self.contains_box(x, z, width) || self.damage_per_block <= 0.0 {
            return None;
        }
        let past = self.distance(x, z) + self.safe_zone;
        (past < 0.0).then(|| (-past * self.damage_per_block).floor().max(1.0) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinks_evenly_and_hurts_outside() {
        let mut border = WorldBorder::default();
        border.set_size(100.0);
        assert!(border.contains(49.9, -50.0));
        assert!(!border.contains(50.0, 0.0));
        assert_eq!(border.distance(40.0, 0.0), 10.0);
        // за стеной запас в пять блоков ничего не стоит, дальше по 0.2 за блок, но не меньше 1
        assert_eq!(border.damage_at(54.0, 0.0, 0.6), None);
        assert_eq!(border.damage_at(56.0, 0.0, 0.6), Some(1.0));
        assert_eq!(border.damage_at(75.0, 0.0, 0.6), Some(4.0));
        border.lerp(100.0, 50.0, 10);
        border.tick();
        assert_eq!((border.size(), border.lerp_time()), (95.0, 9));
        let saved = border.save();
        assert_eq!(WorldBorder::load(Some(&saved)).target(), 50.0);
        for _ in 0..9 {
            border.tick();
        }
        assert_eq!((border.size(), border.lerp_time()), (50.0, 0));
    }
}
