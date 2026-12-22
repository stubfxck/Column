//! Крепость Нижнего мира (`NetherFortressStructure`, `NetherFortressPieces`): раскладка частей.

use super::bbox::{BoundingBox, Dir};
use super::piece::{Piece, PieceData, PiecesBuilder};
use crate::random::Random;

const MAX_DEPTH: i32 = 30;

/// Вид части; имена как в реестре `structure_piece`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    BridgeStraight,
    BridgeCrossing,
    RoomCrossing,
    StairsRoom,
    MonsterThrone,
    CastleEntrance,
    SmallCorridor,
    SmallCorridorCrossing,
    RightTurn,
    LeftTurn,
    CorridorStairs,
    Balcony,
    StalkRoom,
    EndFiller,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Kind::BridgeStraight => "nebs",
            Kind::BridgeCrossing => "nebcr",
            Kind::RoomCrossing => "nerc",
            Kind::StairsRoom => "nesr",
            Kind::MonsterThrone => "nemt",
            Kind::CastleEntrance => "nece",
            Kind::SmallCorridor => "nesc",
            Kind::SmallCorridorCrossing => "nescsc",
            Kind::RightTurn => "nescrt",
            Kind::LeftTurn => "nesclt",
            Kind::CorridorStairs => "neccs",
            Kind::Balcony => "nectb",
            Kind::StalkRoom => "necsr",
            Kind::EndFiller => "nebef",
        }
    }

    /// Смещение от точки входа и размеры рамки (`createPiece`).
    fn shape(self) -> ((i32, i32, i32), (i32, i32, i32)) {
        match self {
            Kind::BridgeStraight => ((-1, -3, 0), (5, 10, 19)),
            Kind::BridgeCrossing => ((-8, -3, 0), (19, 10, 19)),
            Kind::RoomCrossing => ((-2, 0, 0), (7, 9, 7)),
            Kind::StairsRoom => ((-2, 0, 0), (7, 11, 7)),
            Kind::MonsterThrone => ((-2, 0, 0), (7, 8, 9)),
            Kind::CastleEntrance | Kind::StalkRoom => ((-5, -3, 0), (13, 14, 13)),
            Kind::SmallCorridor
            | Kind::SmallCorridorCrossing
            | Kind::RightTurn
            | Kind::LeftTurn => ((-1, 0, 0), (5, 7, 5)),
            Kind::CorridorStairs => ((-1, -7, 0), (5, 14, 10)),
            Kind::Balcony => ((-3, 0, 0), (9, 7, 9)),
            Kind::EndFiller => ((-1, -3, 0), (5, 10, 8)),
        }
    }
}

struct Weight {
    kind: Kind,
    weight: i32,
    max_place: i32,
    place_count: i32,
    allow_in_row: bool,
}

fn weights(table: &[(Kind, i32, i32, bool)]) -> Vec<Weight> {
    table
        .iter()
        .map(|&(kind, weight, max_place, allow_in_row)| Weight {
            kind,
            weight,
            max_place,
            place_count: 0,
            allow_in_row,
        })
        .collect()
}

/// Состояние раскладки (`StartPiece` и построенные части).
struct Layout {
    builder: PiecesBuilder,
    bridge: Vec<Weight>,
    castle: Vec<Weight>,
    previous: Option<Kind>,
    pending: Vec<Piece>,
    start_min: (i32, i32),
}

impl Layout {
    /// `createPiece` нужного вида: рамка, проверка столкновений и случайные признаки.
    fn create(
        &self,
        kind: Kind,
        random: &mut impl Random,
        foot: (i32, i32, i32),
        dir: Dir,
        depth: i32,
    ) -> Option<Piece> {
        let (off, (w, h, d)) = kind.shape();
        let bbox = BoundingBox::orient(foot, off, w, h, d, dir);
        if bbox.min_y <= 10 || self.builder.find_collision(&bbox).is_some() {
            return None;
        }
        let (flag, seed) = match kind {
            Kind::RightTurn | Kind::LeftTurn => (random.next_int_bounded(3) == 0, 0),
            Kind::EndFiller => (false, random.next_int()),
            _ => (false, 0),
        };
        Some(Piece {
            kind: kind.id(),
            bbox,
            orientation: Some(dir),
            gen_depth: depth,
            data: PieceData::Fortress { flag, seed },
        })
    }

    /// `generatePiece`: взвешенный выбор из списка, при неудаче заглушка моста.
    fn pick(
        &mut self,
        castle: bool,
        random: &mut impl Random,
        foot: (i32, i32, i32),
        dir: Dir,
        depth: i32,
    ) -> Option<Piece> {
        let list = if castle { &self.castle } else { &self.bridge };
        let open = list
            .iter()
            .any(|w| w.max_place > 0 && w.place_count < w.max_place);
        let total: i32 = list.iter().map(|w| w.weight).sum();
        if open && total > 0 && depth <= MAX_DEPTH {
            for _ in 0..5 {
                let mut selection = random.next_int_bounded(total);
                let len = if castle {
                    self.castle.len()
                } else {
                    self.bridge.len()
                };
                for i in 0..len {
                    let entry = if castle {
                        &self.castle[i]
                    } else {
                        &self.bridge[i]
                    };
                    selection -= entry.weight;
                    if selection >= 0 {
                        continue;
                    }
                    let kind = entry.kind;
                    let full = entry.max_place != 0 && entry.place_count >= entry.max_place;
                    if full || (self.previous == Some(kind) && !entry.allow_in_row) {
                        break;
                    }
                    if let Some(piece) = self.create(kind, random, foot, dir, depth) {
                        let list = if castle {
                            &mut self.castle
                        } else {
                            &mut self.bridge
                        };
                        list[i].place_count += 1;
                        if list[i].max_place != 0 && list[i].place_count >= list[i].max_place {
                            list.remove(i);
                        }
                        self.previous = Some(kind);
                        return Some(piece);
                    }
                }
            }
        }
        self.create(Kind::EndFiller, random, foot, dir, depth)
    }

    /// `generateAndAddPiece`: дальше 112 блоков от старта заглушка не добавляется,
    /// но случайное число на нее тратится.
    fn add_child(
        &mut self,
        castle: bool,
        random: &mut impl Random,
        foot: (i32, i32, i32),
        dir: Dir,
        depth: i32,
    ) {
        if (foot.0 - self.start_min.0).abs() > 112 || (foot.2 - self.start_min.1).abs() > 112 {
            self.create(Kind::EndFiller, random, foot, dir, depth);
            return;
        }
        if let Some(piece) = self.pick(castle, random, foot, dir, depth + 1) {
            self.builder.add(piece.clone());
            self.pending.push(piece);
        }
    }

    fn forward(
        &mut self,
        p: &Piece,
        random: &mut impl Random,
        x_off: i32,
        y_off: i32,
        castle: bool,
    ) {
        let b = p.bbox;
        let y = b.min_y + y_off;
        let (foot, dir) = match p.orientation.expect("часть без ориентации") {
            Dir::North => ((b.min_x + x_off, y, b.min_z - 1), Dir::North),
            Dir::South => ((b.min_x + x_off, y, b.max_z + 1), Dir::South),
            Dir::West => ((b.min_x - 1, y, b.min_z + x_off), Dir::West),
            Dir::East => ((b.max_x + 1, y, b.min_z + x_off), Dir::East),
            _ => return,
        };
        self.add_child(castle, random, foot, dir, p.gen_depth);
    }

    fn left(&mut self, p: &Piece, random: &mut impl Random, y_off: i32, z_off: i32, castle: bool) {
        let b = p.bbox;
        let y = b.min_y + y_off;
        let (foot, dir) = match p.orientation.expect("часть без ориентации") {
            Dir::North | Dir::South => ((b.min_x - 1, y, b.min_z + z_off), Dir::West),
            Dir::West | Dir::East => ((b.min_x + z_off, y, b.min_z - 1), Dir::North),
            _ => return,
        };
        self.add_child(castle, random, foot, dir, p.gen_depth);
    }

    fn right(&mut self, p: &Piece, random: &mut impl Random, y_off: i32, z_off: i32, castle: bool) {
        let b = p.bbox;
        let y = b.min_y + y_off;
        let (foot, dir) = match p.orientation.expect("часть без ориентации") {
            Dir::North | Dir::South => ((b.max_x + 1, y, b.min_z + z_off), Dir::East),
            Dir::West | Dir::East => ((b.min_x + z_off, y, b.max_z + 1), Dir::South),
            _ => return,
        };
        self.add_child(castle, random, foot, dir, p.gen_depth);
    }

    /// `addChildren` части.
    fn add_children(&mut self, p: &Piece, random: &mut impl Random) {
        match p.kind {
            "nebcr" => {
                self.forward(p, random, 8, 3, false);
                self.left(p, random, 3, 8, false);
                self.right(p, random, 3, 8, false);
            }
            "nebs" => self.forward(p, random, 1, 3, false),
            "neccs" | "nesc" => self.forward(p, random, 1, 0, true),
            "nectb" => {
                let z = match p.orientation {
                    Some(Dir::West | Dir::North) => 5,
                    _ => 1,
                };
                let castle = random.next_int_bounded(8) > 0;
                self.left(p, random, 0, z, castle);
                let castle = random.next_int_bounded(8) > 0;
                self.right(p, random, 0, z, castle);
            }
            "nece" => self.forward(p, random, 5, 3, true),
            "nescsc" => {
                self.forward(p, random, 1, 0, true);
                self.left(p, random, 0, 1, true);
                self.right(p, random, 0, 1, true);
            }
            "nesclt" => self.left(p, random, 0, 1, true),
            "nescrt" => self.right(p, random, 0, 1, true),
            "necsr" => {
                self.forward(p, random, 5, 3, true);
                self.forward(p, random, 5, 11, true);
            }
            "nerc" => {
                self.forward(p, random, 2, 0, false);
                self.left(p, random, 0, 2, false);
                self.right(p, random, 0, 2, false);
            }
            "nesr" => self.right(p, random, 6, 2, false),
            _ => {}
        }
    }
}

/// `NetherFortressStructure.generatePieces`: стартовый перекресток в `(west, 64, north)`,
/// рост частей в случайном порядке и сдвиг в пределы высот 48..70.
pub fn generate(random: &mut impl Random, west: i32, north: i32) -> PiecesBuilder {
    let dir = Dir::HORIZONTAL[random.next_int_bounded(4) as usize];
    let bbox = BoundingBox::new(west, 64, north, west + 18, 73, north + 18);
    let start = Piece {
        kind: "nebcr",
        bbox,
        orientation: Some(dir),
        gen_depth: 0,
        data: PieceData::Fortress {
            flag: false,
            seed: 0,
        },
    };
    use Kind::*;
    let mut layout = Layout {
        builder: PiecesBuilder::default(),
        bridge: weights(&[
            (BridgeStraight, 30, 0, true),
            (BridgeCrossing, 10, 4, false),
            (RoomCrossing, 10, 4, false),
            (StairsRoom, 10, 3, false),
            (MonsterThrone, 5, 2, false),
            (CastleEntrance, 5, 1, false),
        ]),
        castle: weights(&[
            (SmallCorridor, 25, 0, true),
            (SmallCorridorCrossing, 15, 5, false),
            (RightTurn, 5, 10, false),
            (LeftTurn, 5, 10, false),
            (CorridorStairs, 10, 3, true),
            (Balcony, 7, 2, false),
            (StalkRoom, 5, 2, false),
        ]),
        previous: None,
        pending: Vec::new(),
        start_min: (bbox.min_x, bbox.min_z),
    };
    layout.builder.add(start.clone());
    layout.add_children(&start, random);
    while !layout.pending.is_empty() {
        let pos = random.next_int_bounded(layout.pending.len() as i32) as usize;
        let piece = layout.pending.remove(pos);
        layout.add_children(&piece, random);
    }
    move_inside_heights(&mut layout.builder, random, 48, 70);
    layout.builder
}

/// `StructurePiecesBuilder.moveInsideHeights`.
fn move_inside_heights(
    builder: &mut PiecesBuilder,
    random: &mut impl Random,
    lowest: i32,
    highest: i32,
) {
    let b = builder.bounding_box();
    let span = highest - lowest + 1 - b.y_span();
    let y = if span > 1 {
        lowest + random.next_int_bounded(span)
    } else {
        lowest
    };
    builder.offset_vertically(y - b.min_y);
}
