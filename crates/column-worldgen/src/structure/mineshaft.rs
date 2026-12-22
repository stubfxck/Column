//! Шахты (`MineshaftStructure`, `MineshaftPieces`): рекурсивная раскладка комнат,
//! коридоров, перекрестков и лестниц. Здесь только стадия старта: рамки и случайные выборы.

use super::bbox::{BoundingBox, Dir};
use super::piece::{MineshaftPart, Piece, PieceData, PiecesBuilder};
use crate::random::Random;

const MAX_DEPTH: i32 = 8;

fn piece(
    kind: &'static str,
    depth: i32,
    bbox: BoundingBox,
    dir: Option<Dir>,
    mesa: bool,
    part: MineshaftPart,
) -> Piece {
    Piece {
        kind,
        bbox,
        orientation: dir,
        gen_depth: depth,
        data: PieceData::Mineshaft { mesa, part },
    }
}

/// Рамка относительно точки основания, сдвинутая на нее.
fn at(foot: (i32, i32, i32), b: [i32; 6]) -> BoundingBox {
    BoundingBox::new(b[0], b[1], b[2], b[3], b[4], b[5]).moved(foot.0, foot.1, foot.2)
}

fn find_corridor(
    builder: &PiecesBuilder,
    random: &mut impl Random,
    foot: (i32, i32, i32),
    dir: Dir,
) -> Option<BoundingBox> {
    let mut length = random.next_int_bounded(3) + 2;
    while length > 0 {
        let block_length = length * 5;
        let b = match dir {
            Dir::South => [0, 0, 0, 2, 2, block_length - 1],
            Dir::West => [-(block_length - 1), 0, 0, 0, 2, 2],
            Dir::East => [0, 0, 0, block_length - 1, 2, 2],
            _ => [0, 0, -(block_length - 1), 2, 2, 0],
        };
        let b = at(foot, b);
        if builder.find_collision(&b).is_none() {
            return Some(b);
        }
        length -= 1;
    }
    None
}

fn find_crossing(
    builder: &PiecesBuilder,
    random: &mut impl Random,
    foot: (i32, i32, i32),
    dir: Dir,
) -> Option<BoundingBox> {
    let y1 = if random.next_int_bounded(4) == 0 {
        6
    } else {
        2
    };
    let b = match dir {
        Dir::South => [-1, 0, 0, 3, y1, 4],
        Dir::West => [-4, 0, -1, 0, y1, 3],
        Dir::East => [0, 0, -1, 4, y1, 3],
        _ => [-1, 0, -4, 3, y1, 0],
    };
    let b = at(foot, b);
    builder.find_collision(&b).is_none().then_some(b)
}

fn find_stairs(builder: &PiecesBuilder, foot: (i32, i32, i32), dir: Dir) -> Option<BoundingBox> {
    let b = match dir {
        Dir::South => [0, -5, 0, 2, 2, 8],
        Dir::West => [-8, -5, 0, 0, 2, 2],
        Dir::East => [0, -5, 0, 8, 2, 2],
        _ => [0, -5, -8, 2, 2, 0],
    };
    let b = at(foot, b);
    builder.find_collision(&b).is_none().then_some(b)
}

/// `createRandomShaftPiece`.
fn create_random_piece(
    builder: &PiecesBuilder,
    random: &mut impl Random,
    foot: (i32, i32, i32),
    dir: Dir,
    gen_depth: i32,
    mesa: bool,
) -> Option<Piece> {
    let selection = random.next_int_bounded(100);
    if selection >= 80 {
        let b = find_crossing(builder, random, foot, dir)?;
        let two_floored = b.y_span() > 3;
        Some(piece(
            "mscrossing",
            gen_depth,
            b,
            None,
            mesa,
            MineshaftPart::Crossing {
                direction: dir,
                two_floored,
            },
        ))
    } else if selection >= 70 {
        let b = find_stairs(builder, foot, dir)?;
        Some(piece(
            "msstairs",
            gen_depth,
            b,
            Some(dir),
            mesa,
            MineshaftPart::Stairs,
        ))
    } else {
        let b = find_corridor(builder, random, foot, dir)?;
        let has_rails = random.next_int_bounded(3) == 0;
        let spider = !has_rails && random.next_int_bounded(23) == 0;
        let num_sections = if dir.is_z_axis() {
            b.z_span() / 5
        } else {
            b.x_span() / 5
        };
        Some(piece(
            "mscorridor",
            gen_depth,
            b,
            Some(dir),
            mesa,
            MineshaftPart::Corridor {
                has_rails,
                spider,
                placed_spider: false,
                num_sections,
            },
        ))
    }
}

/// `generateAndAddPiece`: возвращает рамку добавленной части.
fn generate_and_add(
    start_min: (i32, i32),
    builder: &mut PiecesBuilder,
    random: &mut impl Random,
    foot: (i32, i32, i32),
    dir: Dir,
    depth: i32,
    mesa: bool,
) -> Option<BoundingBox> {
    if depth > MAX_DEPTH {
        return None;
    }
    if (foot.0 - start_min.0).abs() > 80 || (foot.2 - start_min.1).abs() > 80 {
        return None;
    }
    let new_piece = create_random_piece(builder, random, foot, dir, depth + 1, mesa)?;
    let bbox = new_piece.bbox;
    builder.add(new_piece.clone());
    add_children(&new_piece, start_min, builder, random);
    Some(bbox)
}

/// `addChildren` для части, уже добавленной в `builder`.
fn add_children(
    p: &Piece,
    start_min: (i32, i32),
    builder: &mut PiecesBuilder,
    random: &mut impl Random,
) {
    let PieceData::Mineshaft { mesa, part } = &p.data else {
        unreachable!()
    };
    let mesa = *mesa;
    let b = p.bbox;
    let depth = p.gen_depth;
    match part {
        MineshaftPart::Corridor { .. } => {
            let end = random.next_int_bounded(4);
            let orientation = p.orientation.expect("коридор без ориентации");
            // (x, z, направление) для выбранного конца; y выбирается при вызове.
            let (x, z, d) = match orientation {
                Dir::South => match end {
                    0 | 1 => (b.min_x, b.max_z + 1, orientation),
                    2 => (b.min_x - 1, b.max_z - 3, Dir::West),
                    _ => (b.max_x + 1, b.max_z - 3, Dir::East),
                },
                Dir::West => match end {
                    0 | 1 => (b.min_x - 1, b.min_z, orientation),
                    2 => (b.min_x, b.min_z - 1, Dir::North),
                    _ => (b.min_x, b.max_z + 1, Dir::South),
                },
                Dir::East => match end {
                    0 | 1 => (b.max_x + 1, b.min_z, orientation),
                    2 => (b.max_x - 3, b.min_z - 1, Dir::North),
                    _ => (b.max_x - 3, b.max_z + 1, Dir::South),
                },
                _ => match end {
                    0 | 1 => (b.min_x, b.min_z - 1, orientation),
                    2 => (b.min_x - 1, b.min_z, Dir::West),
                    _ => (b.max_x + 1, b.min_z, Dir::East),
                },
            };
            let y = b.min_y - 1 + random.next_int_bounded(3);
            generate_and_add(start_min, builder, random, (x, y, z), d, depth, mesa);
            if depth < MAX_DEPTH {
                if !matches!(orientation, Dir::North | Dir::South) {
                    let mut x = b.min_x + 3;
                    while x + 3 <= b.max_x {
                        let selection = random.next_int_bounded(5);
                        if selection == 0 {
                            generate_and_add(
                                start_min,
                                builder,
                                random,
                                (x, b.min_y, b.min_z - 1),
                                Dir::North,
                                depth + 1,
                                mesa,
                            );
                        } else if selection == 1 {
                            generate_and_add(
                                start_min,
                                builder,
                                random,
                                (x, b.min_y, b.max_z + 1),
                                Dir::South,
                                depth + 1,
                                mesa,
                            );
                        }
                        x += 5;
                    }
                } else {
                    let mut z = b.min_z + 3;
                    while z + 3 <= b.max_z {
                        let selection = random.next_int_bounded(5);
                        if selection == 0 {
                            generate_and_add(
                                start_min,
                                builder,
                                random,
                                (b.min_x - 1, b.min_y, z),
                                Dir::West,
                                depth + 1,
                                mesa,
                            );
                        } else if selection == 1 {
                            generate_and_add(
                                start_min,
                                builder,
                                random,
                                (b.max_x + 1, b.min_y, z),
                                Dir::East,
                                depth + 1,
                                mesa,
                            );
                        }
                        z += 5;
                    }
                }
            }
        }
        MineshaftPart::Crossing {
            direction,
            two_floored,
        } => {
            let ways: [((i32, i32), Dir); 3] = match direction {
                Dir::South => [
                    ((b.min_x + 1, b.max_z + 1), Dir::South),
                    ((b.min_x - 1, b.min_z + 1), Dir::West),
                    ((b.max_x + 1, b.min_z + 1), Dir::East),
                ],
                Dir::West => [
                    ((b.min_x + 1, b.min_z - 1), Dir::North),
                    ((b.min_x + 1, b.max_z + 1), Dir::South),
                    ((b.min_x - 1, b.min_z + 1), Dir::West),
                ],
                Dir::East => [
                    ((b.min_x + 1, b.min_z - 1), Dir::North),
                    ((b.min_x + 1, b.max_z + 1), Dir::South),
                    ((b.max_x + 1, b.min_z + 1), Dir::East),
                ],
                _ => [
                    ((b.min_x + 1, b.min_z - 1), Dir::North),
                    ((b.min_x - 1, b.min_z + 1), Dir::West),
                    ((b.max_x + 1, b.min_z + 1), Dir::East),
                ],
            };
            for ((x, z), d) in ways {
                generate_and_add(start_min, builder, random, (x, b.min_y, z), d, depth, mesa);
            }
            if *two_floored {
                let y = b.min_y + 3 + 1;
                if random.next_bool() {
                    generate_and_add(
                        start_min,
                        builder,
                        random,
                        (b.min_x + 1, y, b.min_z - 1),
                        Dir::North,
                        depth,
                        mesa,
                    );
                }
                if random.next_bool() {
                    generate_and_add(
                        start_min,
                        builder,
                        random,
                        (b.min_x - 1, y, b.min_z + 1),
                        Dir::West,
                        depth,
                        mesa,
                    );
                }
                if random.next_bool() {
                    generate_and_add(
                        start_min,
                        builder,
                        random,
                        (b.max_x + 1, y, b.min_z + 1),
                        Dir::East,
                        depth,
                        mesa,
                    );
                }
                if random.next_bool() {
                    generate_and_add(
                        start_min,
                        builder,
                        random,
                        (b.min_x + 1, y, b.max_z + 1),
                        Dir::South,
                        depth,
                        mesa,
                    );
                }
            }
        }
        MineshaftPart::Stairs => {
            let (x, z, d) = match p.orientation.expect("лестница без ориентации")
            {
                Dir::South => (b.min_x, b.max_z + 1, Dir::South),
                Dir::West => (b.min_x - 1, b.min_z, Dir::West),
                Dir::East => (b.max_x + 1, b.min_z, Dir::East),
                _ => (b.min_x, b.min_z - 1, Dir::North),
            };
            generate_and_add(start_min, builder, random, (x, b.min_y, z), d, depth, mesa);
        }
        MineshaftPart::Room { .. } => unreachable!("комната добавляет детей отдельно"),
    }
}

/// `MineShaftRoom` + ее `addChildren`; комната это первая часть `builder`.
pub fn generate_room(
    builder: &mut PiecesBuilder,
    random: &mut impl Random,
    west: i32,
    north: i32,
    mesa: bool,
) {
    let max_x = west + 7 + random.next_int_bounded(6);
    let max_y = 54 + random.next_int_bounded(6);
    let max_z = north + 7 + random.next_int_bounded(6);
    let room = BoundingBox::new(west, 50, north, max_x, max_y, max_z);
    builder.add(piece(
        "msroom",
        0,
        room,
        None,
        mesa,
        MineshaftPart::Room {
            entrances: Vec::new(),
        },
    ));
    let start_min = (room.min_x, room.min_z);
    let mut height_space = room.y_span() - 3 - 1;
    if height_space <= 0 {
        height_space = 1;
    }
    let mut entrances = Vec::new();
    // Четыре стены: север, юг, запад, восток.
    for side in 0..4 {
        let span = if side < 2 {
            room.x_span()
        } else {
            room.z_span()
        };
        let mut pos = 0;
        while pos < span {
            pos += random.next_int_bounded(span);
            if pos + 3 > span {
                break;
            }
            let y = room.min_y + random.next_int_bounded(height_space) + 1;
            let (foot, dir) = match side {
                0 => ((room.min_x + pos, y, room.min_z - 1), Dir::North),
                1 => ((room.min_x + pos, y, room.max_z + 1), Dir::South),
                2 => ((room.min_x - 1, y, room.min_z + pos), Dir::West),
                _ => ((room.max_x + 1, y, room.min_z + pos), Dir::East),
            };
            if let Some(c) = generate_and_add(start_min, builder, random, foot, dir, 0, mesa) {
                entrances.push(match side {
                    0 => BoundingBox::new(
                        c.min_x,
                        c.min_y,
                        room.min_z,
                        c.max_x,
                        c.max_y,
                        room.min_z + 1,
                    ),
                    1 => BoundingBox::new(
                        c.min_x,
                        c.min_y,
                        room.max_z - 1,
                        c.max_x,
                        c.max_y,
                        room.max_z,
                    ),
                    2 => BoundingBox::new(
                        room.min_x,
                        c.min_y,
                        c.min_z,
                        room.min_x + 1,
                        c.max_y,
                        c.max_z,
                    ),
                    _ => BoundingBox::new(
                        room.max_x - 1,
                        c.min_y,
                        c.min_z,
                        room.max_x,
                        c.max_y,
                        c.max_z,
                    ),
                });
            }
            pos += 4;
        }
    }
    if let PieceData::Mineshaft {
        part: MineshaftPart::Room { entrances: e },
        ..
    } = &mut builder.pieces[0].data
    {
        *e = entrances;
    }
}

/// `StructurePiecesBuilder.moveBelowSeaLevel`.
pub fn move_below_sea_level(
    builder: &mut PiecesBuilder,
    sea_level: i32,
    min_y: i32,
    random: &mut impl Random,
    offset: i32,
) -> i32 {
    let max_y = sea_level - offset;
    let b = builder.bounding_box();
    let mut y1 = b.y_span() + min_y + 1;
    if y1 < max_y {
        y1 += random.next_int_bounded(max_y - y1);
    }
    let dy = y1 - b.max_y;
    builder.offset_vertically(dy);
    dy
}
