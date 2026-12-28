//! Сборка големов из блоков (`CarvedPumpkinBlock.trySpawnGolem`): фигура ищется в любом
//! повороте, как это делает `BlockPattern.find`.

use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::chunk_of_block;
use crate::advancements::{Event, Subject};
use crate::placement::{self, Pos};

/// Ряды фигуры сверху вниз: `^` голова, `#` тело, `~` пусто, пробел что угодно.
struct Figure {
    rows: &'static [&'static str],
    kind: &'static str,
    body: &'static str,
    /// Клетка фигуры (столбец, ряд), где появится существо.
    feet: (i32, i32),
}

const SNOW: Figure = Figure {
    rows: &["^", "#", "#"],
    kind: "minecraft:snow_golem",
    body: "minecraft:snow_block",
    feet: (0, 2),
};

const IRON: Figure = Figure {
    rows: &["~^~", "###", "~#~"],
    kind: "minecraft:iron_golem",
    body: "minecraft:iron_block",
    feet: (1, 2),
};

const WITHER: Figure = Figure {
    rows: &["^^^", "###", "~#~"],
    kind: "minecraft:wither",
    body: "#minecraft:wither_summon_base_blocks",
    feet: (1, 2),
};

/// `Direction.values()`: вниз, вверх, север, юг, запад, восток.
const DIRECTIONS: [Pos; 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// Клетка (столбец, ряд) фигуры с верхним левым углом `origin` и поворотом `forwards`, `up`.
fn turned(origin: Pos, forwards: Pos, up: Pos, right: i32, down: i32) -> Pos {
    let side = (
        forwards.1 * up.2 - forwards.2 * up.1,
        forwards.2 * up.0 - forwards.0 * up.2,
        forwards.0 * up.1 - forwards.1 * up.0,
    );
    (
        origin.0 - up.0 * down + side.0 * right,
        origin.1 - up.1 * down + side.1 * right,
        origin.2 - up.2 * down + side.2 * right,
    )
}

pub(super) fn pumpkin(name: &str) -> bool {
    matches!(
        name,
        "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern"
    )
}

pub(super) fn wither_skull(name: &str) -> bool {
    matches!(
        name,
        "minecraft:wither_skeleton_skull" | "minecraft:wither_skeleton_wall_skull"
    )
}

impl Game<'_> {
    /// Поставленные за тик тыквы и черепа: не достроили ли они кого-нибудь.
    pub(super) fn run_constructs(&mut self, service: &ChunkService) {
        for pos in std::mem::take(&mut self.constructs) {
            let name = self.shared.world.blocks.reg.name(self.block(pos));
            if pumpkin(name) {
                let _ = self.assemble(pos, &SNOW, service) || self.assemble(pos, &IRON, service);
            } else if wither_skull(name)
                && pos.1 >= self.dimension.vert.min_y
                && self.shared.difficulty() > 0
            {
                self.assemble(pos, &WITHER, service);
            }
        }
    }

    /// Соберется ли кто-то, если в клетку `pos` встанет то, что держит раздатчик.
    pub(super) fn would_assemble(&self, pos: Pos, name: &str) -> bool {
        if pumpkin(name) {
            [&SNOW, &IRON]
                .iter()
                .any(|f| self.find_figure(pos, f, Some((pos, name))).is_some())
        } else {
            wither_skull(name)
                && pos.1 >= self.dimension.vert.min_y + 2
                && self.shared.difficulty() > 0
                && self.find_figure(pos, &WITHER, Some((pos, name))).is_some()
        }
    }

    /// Ищет фигуру вокруг `placed`; найдя, разбирает ее и выпускает существо.
    fn assemble(&mut self, placed: Pos, figure: &Figure, service: &ChunkService) -> bool {
        let Some((cells, forwards)) = self.find_figure(placed, figure, None) else {
            return false;
        };
        let Some(kind) = self.shared.kinds.find(figure.kind) else {
            return false;
        };
        let width = figure.rows[0].len();
        let (column, row) = figure.feet;
        let (x, y, z) = cells[row as usize * width + column as usize];
        let shared = self.shared;
        let random = &mut self.random;
        let edited = service.edit(chunk_of_block(placed), |view| {
            placement::dismantle(&shared.world.blocks, view, &cells, random);
        });
        if let Some(((), edited)) = edited {
            self.publish(edited);
        }
        // иссушитель встает чуть выше и лицом поперек фигуры
        let (lift, yaw) = match figure.kind {
            "minecraft:wither" => (0.55, if forwards.0 != 0 { 0.0 } else { 90.0 }),
            _ => (0.05, 0.0),
        };
        let at = [f64::from(x) + 0.5, f64::from(y) + lift, f64::from(z) + 0.5];
        let made = self.spawn_built(kind, at, yaw);
        self.hail(made, if figure.body == WITHER.body { 50.0 } else { 5.0 });
        true
    }

    /// Все, кто рядом со сложенным существом, его "призвали".
    fn hail(&mut self, made: i32, reach: f64) {
        let (Some((low, high)), Some(name)) = (self.mob_box(made), self.mob_kind_name(made)) else {
            return;
        };
        let name = name.to_string();
        let near: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let (width, height) = p.size();
                let [x, y, z] = p.position;
                let low_side = [x - width / 2.0, y, z - width / 2.0];
                let high_side = [x + width / 2.0, y + height, z + width / 2.0];
                (0..3).all(|a| low_side[a] < high[a] + reach && high_side[a] > low[a] - reach)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in near {
            self.achieve(id, Event::Summoned(Subject::of(&name)));
        }
    }

    /// `BlockPattern.find`: все углы в кубе перед поставленным блоком и все повороты.
    /// Возвращает клетки и направление `forwards`; клетка `assumed` считается уже занятой.
    fn find_figure(
        &self,
        placed: Pos,
        figure: &Figure,
        assumed: Option<(Pos, &str)>,
    ) -> Option<(Vec<Pos>, Pos)> {
        let data = &self.shared.world.blocks;
        let width = figure.rows[0].len();
        let span = width.max(figure.rows.len()) as i32;
        for dz in 0..span {
            for dy in 0..span {
                for dx in 0..span {
                    let origin = (placed.0 + dx, placed.1 + dy, placed.2 + dz);
                    for forwards in DIRECTIONS {
                        for up in DIRECTIONS {
                            let across = forwards.0 * up.0 + forwards.1 * up.1 + forwards.2 * up.2;
                            if across != 0 {
                                continue;
                            }
                            let cells: Vec<Pos> = (0..figure.rows.len() as i32)
                                .flat_map(|down| {
                                    (0..width as i32)
                                        .map(move |right| turned(origin, forwards, up, right, down))
                                })
                                .collect();
                            let glyphs = figure.rows.iter().flat_map(|row| row.chars());
                            let fits = cells.iter().zip(glyphs).all(|(&pos, glyph)| {
                                let state = self.block(pos);
                                let name = match assumed {
                                    Some((at, name)) if at == pos => name,
                                    _ => data.reg.name(state),
                                };
                                match glyph {
                                    '^' if figure.kind == WITHER.kind => wither_skull(name),
                                    '^' => pumpkin(name),
                                    '#' if figure.body.starts_with('#') => {
                                        placement::tagged(data, &figure.body[1..], state)
                                    }
                                    '#' => name == figure.body,
                                    '~' => data.is_air_state(state),
                                    _ => true,
                                }
                            });
                            if fits {
                                return Some((cells, forwards));
                            }
                        }
                    }
                }
            }
        }
        None
    }
}
