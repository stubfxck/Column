//! Океанический монумент: граф комнат `MonumentBuilding.generateRoomGraph`, подбор частей-комнат
//! (`MonumentRoomFitter`) и раскладка детей здания. Ставит блоки `monument_place`.

use super::bbox::{BoundingBox, Dir};
use super::piece::Piece;
use crate::random::Random;

/// Нет соседа.
pub const NONE: usize = usize::MAX;

/// Индексы направлений `Direction.get3DDataValue`.
pub const DOWN: usize = 0;
pub const UP: usize = 1;
pub const NORTH: usize = 2;
pub const SOUTH: usize = 3;
pub const WEST: usize = 4;
pub const EAST: usize = 5;

/// Шаг направления по сетке комнат (`getStepX/Y/Z`).
const STEPS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

fn opposite(d: usize) -> usize {
    d ^ 1
}

/// `RoomDefinition`.
#[derive(Debug, Clone)]
pub struct Room {
    pub index: i32,
    pub conn: [usize; 6],
    pub open: [bool; 6],
    pub claimed: bool,
    pub is_source: bool,
    pub scan_index: i32,
}

impl Room {
    fn new(index: i32) -> Self {
        Self {
            index,
            conn: [NONE; 6],
            open: [false; 6],
            claimed: false,
            is_source: false,
            scan_index: 0,
        }
    }
}

/// `countOpenings`.
pub fn count_openings(room: &Room) -> i32 {
    room.open.iter().filter(|b| **b).count() as i32
}

/// Вид части-комнаты.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    Entry,
    Core,
    DoubleX,
    DoubleXY,
    DoubleY,
    DoubleYZ,
    DoubleZ,
    Simple,
    SimpleTop,
    Wing,
    Penthouse,
}

/// Дочерняя часть здания (`childPieces`); в список частей старта не входит.
#[derive(Debug, Clone)]
pub struct Child {
    pub kind: ChildKind,
    pub bbox: BoundingBox,
    pub room: usize,
    pub main_design: i32,
}

/// Состояние здания: граф комнат и дети.
#[derive(Debug, Clone)]
pub struct MonumentData {
    pub rooms: Vec<Room>,
    pub children: Vec<Child>,
    pub orientation: Dir,
}

fn room_index(x: i32, y: i32, z: i32) -> i32 {
    y * 25 + z * 5 + x
}

fn set_connection(rooms: &mut [Room], a: usize, dir: usize, b: usize) {
    rooms[a].conn[dir] = b;
    rooms[b].conn[opposite(dir)] = a;
}

fn find_source(rooms: &mut [Room], at: usize, scan: i32) -> bool {
    if rooms[at].is_source {
        return true;
    }
    rooms[at].scan_index = scan;
    for i in 0..6 {
        let next = rooms[at].conn[i];
        if next != NONE
            && rooms[at].open[i]
            && rooms[next].scan_index != scan
            && find_source(rooms, next, scan)
        {
            return true;
        }
    }
    false
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut impl Random) {
    let mut i = list.len();
    while i > 1 {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, swap_to);
        i -= 1;
    }
}

/// Рамка комнаты по сетке (`OceanMonumentPiece.makeBoundingBox(orientation, definition, w, h, d)`).
fn room_box(orientation: Dir, index: i32, w: i32, h: i32, d: i32) -> BoundingBox {
    let rx = index % 5;
    let rz = index / 5 % 5;
    let ry = index / 25;
    let mut b = Piece::make_bounding_box(0, 0, 0, orientation, w * 8, h * 4, d * 8);
    match orientation {
        Dir::North => b.move_by(rx * 8, ry * 4, -(rz + d) * 8 + 1),
        Dir::South => b.move_by(rx * 8, ry * 4, rz * 8),
        Dir::West => b.move_by(-(rz + d) * 8 + 1, ry * 4, rx * 8),
        _ => b.move_by(rz * 8, ry * 4, rx * 8),
    }
    b
}

/// Мировая позиция точки здания (`getWorldPos` для рамки и ориентации здания).
fn building_world_pos(frame: &super::toolkit::Frame, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    frame.world_pos(x, y, z)
}

fn corners(a: (i32, i32, i32), b: (i32, i32, i32)) -> BoundingBox {
    BoundingBox::new(
        a.0.min(b.0),
        a.1.min(b.1),
        a.2.min(b.2),
        a.0.max(b.0),
        a.1.max(b.1),
        a.2.max(b.2),
    )
}

/// `generateRoomGraph`: возвращает комнаты, порядок обхода и индексы источника и ядра.
fn generate_room_graph(
    rooms: &mut Vec<Room>,
    random: &mut impl Random,
) -> (Vec<usize>, usize, usize) {
    let mut grid = [NONE; 75];
    let add = |rooms: &mut Vec<Room>, grid: &mut [usize; 75], x, y, z| {
        let pos = room_index(x, y, z);
        grid[pos as usize] = rooms.len();
        rooms.push(Room::new(pos));
    };
    for x in 0..5 {
        for z in 0..4 {
            add(rooms, &mut grid, x, 0, z);
        }
    }
    for x in 0..5 {
        for z in 0..4 {
            add(rooms, &mut grid, x, 1, z);
        }
    }
    for x in 1..4 {
        for z in 0..2 {
            add(rooms, &mut grid, x, 2, z);
        }
    }
    let source = grid[room_index(2, 0, 0) as usize];
    for x in 0..5 {
        for z in 0..5 {
            for y in 0..3 {
                let pos = room_index(x, y, z) as usize;
                if grid[pos] == NONE {
                    continue;
                }
                for (dir, step) in STEPS.iter().enumerate() {
                    let (nx, ny, nz) = (x + step.0, y + step.1, z + step.2);
                    if (0..5).contains(&nx) && (0..5).contains(&nz) && (0..3).contains(&ny) {
                        let npos = room_index(nx, ny, nz) as usize;
                        if grid[npos] != NONE {
                            if nz == z {
                                set_connection(rooms, grid[pos], dir, grid[npos]);
                            } else {
                                set_connection(rooms, grid[pos], opposite(dir), grid[npos]);
                            }
                        }
                    }
                }
            }
        }
    }
    let new_room = |rooms: &mut Vec<Room>, index| {
        rooms.push(Room::new(index));
        rooms.len() - 1
    };
    let roof = new_room(rooms, 1003);
    let left = new_room(rooms, 1001);
    let right = new_room(rooms, 1002);
    set_connection(rooms, grid[room_index(2, 2, 0) as usize], UP, roof);
    set_connection(rooms, grid[room_index(0, 1, 0) as usize], SOUTH, left);
    set_connection(rooms, grid[room_index(4, 1, 0) as usize], SOUTH, right);
    rooms[roof].claimed = true;
    rooms[left].claimed = true;
    rooms[right].claimed = true;
    rooms[source].is_source = true;
    let core = grid[room_index(random.next_int_bounded(4), 0, 2) as usize];
    rooms[core].claimed = true;
    let east = rooms[core].conn[EAST];
    let north = rooms[core].conn[NORTH];
    let up = rooms[core].conn[UP];
    rooms[east].claimed = true;
    rooms[north].claimed = true;
    let east_north = rooms[east].conn[NORTH];
    rooms[east_north].claimed = true;
    rooms[up].claimed = true;
    let east_up = rooms[east].conn[UP];
    rooms[east_up].claimed = true;
    let north_up = rooms[north].conn[UP];
    rooms[north_up].claimed = true;
    let east_north_up = rooms[east_north].conn[UP];
    rooms[east_north_up].claimed = true;

    let mut defs: Vec<usize> = Vec::new();
    for &g in grid.iter() {
        if g != NONE {
            update_openings(&mut rooms[g]);
            defs.push(g);
        }
    }
    update_openings(&mut rooms[roof]);
    shuffle(&mut defs, random);
    let mut scan = 1;
    for &def in &defs {
        let mut close = 0;
        let mut attempts = 0;
        while close < 2 && attempts < 5 {
            attempts += 1;
            let f = random.next_int_bounded(6) as usize;
            if rooms[def].open[f] {
                let of = opposite(f);
                let other = rooms[def].conn[f];
                rooms[def].open[f] = false;
                rooms[other].open[of] = false;
                let a = find_source(rooms, def, scan);
                scan += 1;
                // `&&`: вторая проверка идет только при успехе первой.
                let ok = a && {
                    let r = find_source(rooms, other, scan);
                    scan += 1;
                    r
                };
                if ok {
                    close += 1;
                } else {
                    rooms[def].open[f] = true;
                    rooms[other].open[of] = true;
                }
            }
        }
    }
    defs.push(roof);
    defs.push(left);
    defs.push(right);
    (defs, source, core)
}

fn update_openings(room: &mut Room) {
    for i in 0..6 {
        room.open[i] = room.conn[i] != NONE;
    }
}

fn fits(kind: usize, rooms: &[Room], d: usize) -> bool {
    let r = &rooms[d];
    let free = |dir: usize| r.open[dir] && !rooms[r.conn[dir]].claimed;
    match kind {
        // XY
        0 => {
            if free(EAST) && free(UP) {
                let e = &rooms[r.conn[EAST]];
                e.open[UP] && !rooms[e.conn[UP]].claimed
            } else {
                false
            }
        }
        // YZ
        1 => {
            if free(NORTH) && free(UP) {
                let n = &rooms[r.conn[NORTH]];
                n.open[UP] && !rooms[n.conn[UP]].claimed
            } else {
                false
            }
        }
        // Z
        2 => free(NORTH),
        // X
        3 => free(EAST),
        // Y
        4 => free(UP),
        // SimpleTop
        5 => !r.open[WEST] && !r.open[EAST] && !r.open[NORTH] && !r.open[SOUTH] && !r.open[UP],
        _ => true,
    }
}

/// Создает комнату выбранного подборщика; `claimed` у занятых комнат выставляется здесь.
fn create(
    kind: usize,
    rooms: &mut [Room],
    d: usize,
    orientation: Dir,
    random: &mut impl Random,
) -> Child {
    let mk = |kind, room: usize, w, h, dd, rooms: &[Room]| Child {
        kind,
        bbox: room_box(orientation, rooms[room].index, w, h, dd),
        room,
        main_design: 0,
    };
    match kind {
        0 => {
            rooms[d].claimed = true;
            let e = rooms[d].conn[EAST];
            let u = rooms[d].conn[UP];
            rooms[e].claimed = true;
            rooms[u].claimed = true;
            let eu = rooms[e].conn[UP];
            rooms[eu].claimed = true;
            mk(ChildKind::DoubleXY, d, 2, 2, 1, rooms)
        }
        1 => {
            rooms[d].claimed = true;
            let n = rooms[d].conn[NORTH];
            let u = rooms[d].conn[UP];
            rooms[n].claimed = true;
            rooms[u].claimed = true;
            let nu = rooms[n].conn[UP];
            rooms[nu].claimed = true;
            mk(ChildKind::DoubleYZ, d, 1, 2, 2, rooms)
        }
        2 => {
            let mut source = d;
            if !rooms[d].open[NORTH] || rooms[rooms[d].conn[NORTH]].claimed {
                source = rooms[d].conn[SOUTH];
            }
            rooms[source].claimed = true;
            let n = rooms[source].conn[NORTH];
            rooms[n].claimed = true;
            mk(ChildKind::DoubleZ, source, 1, 1, 2, rooms)
        }
        3 => {
            rooms[d].claimed = true;
            let e = rooms[d].conn[EAST];
            rooms[e].claimed = true;
            mk(ChildKind::DoubleX, d, 2, 1, 1, rooms)
        }
        4 => {
            rooms[d].claimed = true;
            let u = rooms[d].conn[UP];
            rooms[u].claimed = true;
            mk(ChildKind::DoubleY, d, 1, 2, 1, rooms)
        }
        5 => {
            rooms[d].claimed = true;
            mk(ChildKind::SimpleTop, d, 1, 1, 1, rooms)
        }
        _ => {
            rooms[d].claimed = true;
            let mut c = mk(ChildKind::Simple, d, 1, 1, 1, rooms);
            c.main_design = random.next_int_bounded(3);
            c
        }
    }
}

/// Конструктор `MonumentBuilding`: граф, дети и комнаты крыльев/пентхауса.
pub fn build(random: &mut impl Random, bbox: BoundingBox, direction: Dir) -> MonumentData {
    let frame = super::toolkit::Frame::new(bbox, Some(direction));
    let mut rooms: Vec<Room> = Vec::new();
    let (defs, source, core) = generate_room_graph(&mut rooms, random);
    rooms[source].claimed = true;
    let mut children = vec![
        Child {
            kind: ChildKind::Entry,
            bbox: room_box(direction, rooms[source].index, 1, 1, 1),
            room: source,
            main_design: 0,
        },
        Child {
            kind: ChildKind::Core,
            bbox: room_box(direction, rooms[core].index, 2, 2, 2),
            room: core,
            main_design: 0,
        },
    ];
    for &def in &defs {
        if !rooms[def].claimed && rooms[def].index < 75 {
            for kind in 0..7 {
                if fits(kind, &rooms, def) {
                    children.push(create(kind, &mut rooms, def, direction, random));
                    break;
                }
            }
        }
    }
    let offset = building_world_pos(&frame, 9, 0, 22);
    for c in &mut children {
        c.bbox.move_by(offset.0, offset.1, offset.2);
    }
    let left = corners(
        building_world_pos(&frame, 1, 1, 1),
        building_world_pos(&frame, 23, 8, 21),
    );
    let right = corners(
        building_world_pos(&frame, 34, 1, 1),
        building_world_pos(&frame, 56, 8, 21),
    );
    let penthouse = corners(
        building_world_pos(&frame, 22, 13, 22),
        building_world_pos(&frame, 35, 17, 35),
    );
    let wing_random = random.next_int();
    children.push(Child {
        kind: ChildKind::Wing,
        bbox: left,
        room: NONE,
        main_design: wing_random & 1,
    });
    children.push(Child {
        kind: ChildKind::Wing,
        bbox: right,
        room: NONE,
        main_design: wing_random.wrapping_add(1) & 1,
    });
    children.push(Child {
        kind: ChildKind::Penthouse,
        bbox: penthouse,
        room: NONE,
        main_design: 0,
    });
    MonumentData {
        rooms,
        children,
        orientation: direction,
    }
}
