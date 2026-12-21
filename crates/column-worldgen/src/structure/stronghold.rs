//! Крепости (`StrongholdStructure`, `StrongholdPieces`): раскладка частей до проверки портала.

use super::bbox::{BoundingBox, Dir};
use super::piece::{Piece, PieceData, PiecesBuilder, StrongholdExtra};
use crate::random::Random;

const MAX_DEPTH: i32 = 50;

/// Вид части; порядок совпадает с таблицей весов `STRONGHOLD_PIECE_WEIGHTS`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Straight,
    PrisonHall,
    LeftTurn,
    RightTurn,
    RoomCrossing,
    StraightStairsDown,
    StairsDown,
    FiveCrossing,
    ChestCorridor,
    Library,
    PortalRoom,
}

struct Weight {
    kind: Kind,
    weight: i32,
    max_place: i32,
    place_count: i32,
}

impl Weight {
    fn do_place(&self, depth: i32) -> bool {
        let base = self.max_place == 0 || self.place_count < self.max_place;
        match self.kind {
            Kind::Library => base && depth > 4,
            Kind::PortalRoom => base && depth > 5,
            _ => base,
        }
    }

    fn is_valid(&self) -> bool {
        self.max_place == 0 || self.place_count < self.max_place
    }
}

/// Состояние одной попытки раскладки (`StrongholdPieces` + `StartPiece`).
pub struct Layout {
    pub builder: PiecesBuilder,
    weights: Vec<Weight>,
    imposed: Option<Kind>,
    total_weight: i32,
    previous: Option<Kind>,
    pub has_portal_room: bool,
    pending: Vec<Piece>,
    start_min: (i32, i32),
}

fn weights() -> Vec<Weight> {
    use Kind::*;
    [
        (Straight, 40, 0),
        (PrisonHall, 5, 5),
        (LeftTurn, 20, 0),
        (RightTurn, 20, 0),
        (RoomCrossing, 10, 6),
        (StraightStairsDown, 5, 5),
        (StairsDown, 5, 5),
        (FiveCrossing, 5, 4),
        (ChestCorridor, 5, 4),
        (Library, 10, 2),
        (PortalRoom, 20, 1),
    ]
    .into_iter()
    .map(|(kind, weight, max_place)| Weight {
        kind,
        weight,
        max_place,
        place_count: 0,
    })
    .collect()
}

fn random_door(random: &mut impl Random) -> u8 {
    match random.next_int_bounded(5) {
        2 => 1,
        3 => 2,
        4 => 3,
        _ => 0,
    }
}

fn is_ok_box(b: &BoundingBox) -> bool {
    b.min_y > 10
}

fn make(
    kind: &'static str,
    depth: i32,
    bbox: BoundingBox,
    dir: Dir,
    door: u8,
    extra: StrongholdExtra,
) -> Piece {
    Piece {
        kind,
        bbox,
        orientation: Some(dir),
        gen_depth: depth,
        data: PieceData::Stronghold { door, extra },
    }
}

impl Layout {
    /// `StrongholdPieces.resetPieces` + `StartPiece`: стартовая лестница в `(west, 64, north)`.
    pub fn new(random: &mut impl Random, west: i32, north: i32) -> Self {
        let dir = Dir::HORIZONTAL[random.next_int_bounded(4) as usize];
        let (w, h, d) = (5, 11, 5);
        let bbox = if dir.is_z_axis() {
            BoundingBox::new(west, 64, north, west + w - 1, 64 + h - 1, north + d - 1)
        } else {
            BoundingBox::new(west, 64, north, west + d - 1, 64 + h - 1, north + w - 1)
        };
        let start = make("shstart", 0, bbox, dir, 0, StrongholdExtra::Start);
        let mut layout = Self {
            builder: PiecesBuilder::default(),
            weights: weights(),
            imposed: None,
            total_weight: 0,
            previous: None,
            has_portal_room: false,
            pending: Vec::new(),
            start_min: (bbox.min_x, bbox.min_z),
        };
        layout.builder.add(start.clone());
        layout.add_children(&start, random, true);
        layout
    }

    /// Обрабатывает очередь `pendingChildren`, как цикл в `generatePieces`.
    pub fn process_pending(&mut self, random: &mut impl Random) {
        while !self.pending.is_empty() {
            let pos = random.next_int_bounded(self.pending.len() as i32) as usize;
            let piece = self.pending.remove(pos);
            self.add_children(&piece, random, false);
        }
    }

    fn update_weights(&mut self) -> bool {
        let mut any = false;
        self.total_weight = 0;
        for w in &self.weights {
            if w.max_place > 0 && w.place_count < w.max_place {
                any = true;
            }
            self.total_weight += w.weight;
        }
        any
    }

    /// `findAndCreatePieceFactory`.
    fn create(
        &self,
        kind: Kind,
        random: &mut impl Random,
        foot: (i32, i32, i32),
        dir: Dir,
        depth: i32,
    ) -> Option<Piece> {
        let ok = |b: &BoundingBox| is_ok_box(b) && self.builder.find_collision(b).is_none();
        let orient = |off: (i32, i32, i32), w, h, d| BoundingBox::orient(foot, off, w, h, d, dir);
        match kind {
            Kind::Straight => {
                let b = orient((-1, -1, 0), 5, 5, 7);
                if !ok(&b) {
                    return None;
                }
                let door = random_door(random);
                let left = random.next_int_bounded(2) == 0;
                let right = random.next_int_bounded(2) == 0;
                Some(make(
                    "shs",
                    depth,
                    b,
                    dir,
                    door,
                    StrongholdExtra::Straight { left, right },
                ))
            }
            Kind::PrisonHall => {
                let b = orient((-1, -1, 0), 9, 5, 11);
                ok(&b).then(|| {
                    make(
                        "shph",
                        depth,
                        b,
                        dir,
                        random_door(random),
                        StrongholdExtra::None,
                    )
                })
            }
            Kind::LeftTurn => {
                let b = orient((-1, -1, 0), 5, 5, 5);
                ok(&b).then(|| {
                    make(
                        "shlt",
                        depth,
                        b,
                        dir,
                        random_door(random),
                        StrongholdExtra::None,
                    )
                })
            }
            Kind::RightTurn => {
                let b = orient((-1, -1, 0), 5, 5, 5);
                ok(&b).then(|| {
                    make(
                        "shrt",
                        depth,
                        b,
                        dir,
                        random_door(random),
                        StrongholdExtra::None,
                    )
                })
            }
            Kind::RoomCrossing => {
                let b = orient((-4, -1, 0), 11, 7, 11);
                if !ok(&b) {
                    return None;
                }
                let door = random_door(random);
                let kind = random.next_int_bounded(5);
                Some(make(
                    "shrc",
                    depth,
                    b,
                    dir,
                    door,
                    StrongholdExtra::RoomCrossing { kind },
                ))
            }
            Kind::StraightStairsDown => {
                let b = orient((-1, -7, 0), 5, 11, 8);
                ok(&b).then(|| {
                    make(
                        "shssd",
                        depth,
                        b,
                        dir,
                        random_door(random),
                        StrongholdExtra::None,
                    )
                })
            }
            Kind::StairsDown => {
                let b = orient((-1, -7, 0), 5, 11, 5);
                ok(&b).then(|| {
                    make(
                        "shsd",
                        depth,
                        b,
                        dir,
                        random_door(random),
                        StrongholdExtra::None,
                    )
                })
            }
            Kind::FiveCrossing => {
                let b = orient((-4, -3, 0), 10, 9, 11);
                if !ok(&b) {
                    return None;
                }
                let door = random_door(random);
                let left_low = random.next_bool();
                let left_high = random.next_bool();
                let right_low = random.next_bool();
                let right_high = random.next_int_bounded(3) > 0;
                Some(make(
                    "sh5c",
                    depth,
                    b,
                    dir,
                    door,
                    StrongholdExtra::FiveCrossing {
                        left_low,
                        left_high,
                        right_low,
                        right_high,
                    },
                ))
            }
            Kind::ChestCorridor => {
                let b = orient((-1, -1, 0), 5, 5, 7);
                ok(&b).then(|| {
                    make(
                        "shcc",
                        depth,
                        b,
                        dir,
                        random_door(random),
                        StrongholdExtra::ChestCorridor { placed: false },
                    )
                })
            }
            Kind::Library => {
                let mut b = orient((-4, -1, 0), 14, 11, 15);
                if !ok(&b) {
                    b = orient((-4, -1, 0), 14, 6, 15);
                    if !ok(&b) {
                        return None;
                    }
                }
                let door = random_door(random);
                let tall = b.y_span() > 6;
                Some(make(
                    "shli",
                    depth,
                    b,
                    dir,
                    door,
                    StrongholdExtra::Library { tall },
                ))
            }
            Kind::PortalRoom => {
                let b = orient((-4, -1, 0), 11, 8, 16);
                ok(&b).then(|| {
                    make(
                        "shpr",
                        depth,
                        b,
                        dir,
                        0,
                        StrongholdExtra::PortalRoom { spawner: false },
                    )
                })
            }
        }
    }

    /// `FillerCorridor.findPieceBox`.
    fn filler_box(&self, foot: (i32, i32, i32), dir: Dir) -> Option<BoundingBox> {
        let b = BoundingBox::orient(foot, (-1, -1, 0), 5, 5, 4, dir);
        let hit = &self.builder.pieces[self.builder.find_collision(&b)?];
        if hit.bbox.min_y == b.min_y {
            for depth in [2, 1] {
                let b = BoundingBox::orient(foot, (-1, -1, 0), 5, 5, depth, dir);
                if !hit.bbox.intersects(&b) {
                    return Some(BoundingBox::orient(foot, (-1, -1, 0), 5, 5, depth + 1, dir));
                }
            }
        }
        None
    }

    /// `generatePieceFromSmallDoor`.
    fn piece_from_small_door(
        &mut self,
        random: &mut impl Random,
        foot: (i32, i32, i32),
        dir: Dir,
        depth: i32,
    ) -> Option<Piece> {
        if !self.update_weights() {
            return None;
        }
        if let Some(imposed) = self.imposed {
            let piece = self.create(imposed, random, foot, dir, depth);
            self.imposed = None;
            if piece.is_some() {
                return piece;
            }
        }
        let mut attempts = 0;
        while attempts < 5 {
            attempts += 1;
            let mut selection = random.next_int_bounded(self.total_weight);
            for i in 0..self.weights.len() {
                selection -= self.weights[i].weight;
                if selection < 0 {
                    if !self.weights[i].do_place(depth)
                        || Some(self.weights[i].kind) == self.previous
                    {
                        break;
                    }
                    let kind = self.weights[i].kind;
                    if let Some(piece) = self.create(kind, random, foot, dir, depth) {
                        self.weights[i].place_count += 1;
                        self.previous = Some(kind);
                        if !self.weights[i].is_valid() {
                            self.weights.remove(i);
                        }
                        return Some(piece);
                    }
                }
            }
        }
        let b = self.filler_box(foot, dir)?;
        (b.min_y > 1).then(|| make("shfc", depth, b, dir, 0, StrongholdExtra::Filler))
    }

    /// `StrongholdPieces.generateAndAddPiece`.
    fn generate_and_add(
        &mut self,
        random: &mut impl Random,
        foot: (i32, i32, i32),
        dir: Dir,
        depth: i32,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        if (foot.0 - self.start_min.0).abs() > 112 || (foot.2 - self.start_min.1).abs() > 112 {
            return;
        }
        if let Some(piece) = self.piece_from_small_door(random, foot, dir, depth + 1) {
            self.builder.add(piece.clone());
            self.pending.push(piece);
        }
    }

    fn forward(&mut self, p: &Piece, random: &mut impl Random, x_off: i32, y_off: i32) {
        let b = p.bbox;
        let y = b.min_y + y_off;
        let (foot, dir) = match p.orientation.expect("часть без ориентации") {
            Dir::North => ((b.min_x + x_off, y, b.min_z - 1), Dir::North),
            Dir::South => ((b.min_x + x_off, y, b.max_z + 1), Dir::South),
            Dir::West => ((b.min_x - 1, y, b.min_z + x_off), Dir::West),
            Dir::East => ((b.max_x + 1, y, b.min_z + x_off), Dir::East),
            _ => return,
        };
        self.generate_and_add(random, foot, dir, p.gen_depth);
    }

    fn left(&mut self, p: &Piece, random: &mut impl Random, y_off: i32, z_off: i32) {
        let b = p.bbox;
        let y = b.min_y + y_off;
        let (foot, dir) = match p.orientation.expect("часть без ориентации") {
            Dir::North | Dir::South => ((b.min_x - 1, y, b.min_z + z_off), Dir::West),
            Dir::West | Dir::East => ((b.min_x + z_off, y, b.min_z - 1), Dir::North),
            _ => return,
        };
        self.generate_and_add(random, foot, dir, p.gen_depth);
    }

    fn right(&mut self, p: &Piece, random: &mut impl Random, y_off: i32, z_off: i32) {
        let b = p.bbox;
        let y = b.min_y + y_off;
        let (foot, dir) = match p.orientation.expect("часть без ориентации") {
            Dir::North | Dir::South => ((b.max_x + 1, y, b.min_z + z_off), Dir::East),
            Dir::West | Dir::East => ((b.min_x + z_off, y, b.max_z + 1), Dir::South),
            _ => return,
        };
        self.generate_and_add(random, foot, dir, p.gen_depth);
    }

    /// `addChildren` части.
    fn add_children(&mut self, p: &Piece, random: &mut impl Random, is_start: bool) {
        let PieceData::Stronghold { extra, .. } = &p.data else {
            unreachable!()
        };
        let orientation = p.orientation;
        match (p.kind, extra) {
            ("shstart", _) | ("shsd", _) => {
                if is_start {
                    self.imposed = Some(Kind::FiveCrossing);
                }
                self.forward(p, random, 1, 1);
            }
            ("shs", StrongholdExtra::Straight { left, right }) => {
                self.forward(p, random, 1, 1);
                if *left {
                    self.left(p, random, 1, 2);
                }
                if *right {
                    self.right(p, random, 1, 2);
                }
            }
            ("shph" | "shssd" | "shcc", _) => self.forward(p, random, 1, 1),
            ("shlt", _) => {
                if !matches!(orientation, Some(Dir::North | Dir::East)) {
                    self.right(p, random, 1, 1);
                } else {
                    self.left(p, random, 1, 1);
                }
            }
            ("shrt", _) => {
                if !matches!(orientation, Some(Dir::North | Dir::East)) {
                    self.left(p, random, 1, 1);
                } else {
                    self.right(p, random, 1, 1);
                }
            }
            ("shrc", _) => {
                self.forward(p, random, 4, 1);
                self.left(p, random, 1, 4);
                self.right(p, random, 1, 4);
            }
            (
                "sh5c",
                StrongholdExtra::FiveCrossing {
                    left_low,
                    left_high,
                    right_low,
                    right_high,
                },
            ) => {
                let (mut a, mut b) = (3, 5);
                if matches!(orientation, Some(Dir::West | Dir::North)) {
                    a = 8 - a;
                    b = 8 - b;
                }
                self.forward(p, random, 5, 1);
                if *left_low {
                    self.left(p, random, a, 1);
                }
                if *left_high {
                    self.left(p, random, b, 7);
                }
                if *right_low {
                    self.right(p, random, a, 1);
                }
                if *right_high {
                    self.right(p, random, b, 7);
                }
            }
            ("shpr", _) => self.has_portal_room = true,
            _ => {}
        }
    }
}
