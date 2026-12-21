//! Лесной особняк (`WoodlandMansionStructure`, `WoodlandMansionPieces`): сетка комнат и раскладка
//! шаблонов. Блоки ставятся позже; здесь — порядок частей, их позиции, повороты и зеркала.

use super::bbox::Dir;
use super::generate::{GenContext, Stub};
use super::piece::{Piece, TemplateExtra};
use crate::features::template::{Mirror, Rotation, rotate_dir};
use crate::random::Random;

type Pos = (i32, i32, i32);

fn rel(p: Pos, d: Dir, n: i32) -> Pos {
    let s = d.step();
    (p.0 + s.0 * n, p.1 + s.1 * n, p.2 + s.2 * n)
}

fn above(p: Pos, n: i32) -> Pos {
    (p.0, p.1 + n, p.2)
}

/// `Rotation.getRotated`: сумма поворотов.
fn add(a: Rotation, b: Rotation) -> Rotation {
    Rotation::ALL[(a.steps() + b.steps()) % 4]
}

/// `Direction.from2DDataValue`: юг, запад, север, восток.
fn from_2d(v: i32) -> Dir {
    [Dir::South, Dir::West, Dir::North, Dir::East][v as usize]
}

const CORRIDOR: i32 = 1;
const ROOM_1X1: i32 = 65536;
const ROOM_1X2: i32 = 131072;
const ROOM_2X2: i32 = 262144;
const ROOM_ORIGIN_FLAG: i32 = 1048576;
const ROOM_DOOR_FLAG: i32 = 2097152;
const ROOM_STAIRS_FLAG: i32 = 4194304;
const ROOM_CORRIDOR_FLAG: i32 = 8388608;
const ROOM_TYPE_MASK: i32 = 983040;
const ROOM_ID_MASK: i32 = 65535;

/// `SimpleGrid`.
#[derive(Clone)]
struct Grid {
    cells: Vec<i32>,
    width: i32,
    height: i32,
    outside: i32,
}

impl Grid {
    fn new(width: i32, height: i32, outside: i32) -> Self {
        Self {
            cells: vec![0; (width * height) as usize],
            width,
            height,
            outside,
        }
    }

    fn inside(&self, x: i32, y: i32) -> bool {
        x >= 0 && x < self.width && y >= 0 && y < self.height
    }

    fn set(&mut self, x: i32, y: i32, value: i32) {
        if self.inside(x, y) {
            self.cells[(x * self.height + y) as usize] = value;
        }
    }

    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, value: i32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.set(x, y, value);
            }
        }
    }

    fn get(&self, x: i32, y: i32) -> i32 {
        if self.inside(x, y) {
            self.cells[(x * self.height + y) as usize]
        } else {
            self.outside
        }
    }

    fn set_if(&mut self, x: i32, y: i32, if_value: i32, value: i32) {
        if self.get(x, y) == if_value {
            self.set(x, y, value);
        }
    }

    fn edges_to(&self, x: i32, y: i32, v: i32) -> bool {
        self.get(x - 1, y) == v
            || self.get(x + 1, y) == v
            || self.get(x, y + 1) == v
            || self.get(x, y - 1) == v
    }
}

fn is_house(grid: &Grid, x: i32, y: i32) -> bool {
    matches!(grid.get(x, y), 1..=4)
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut impl Random) {
    let mut i = list.len();
    while i > 1 {
        let to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, to);
        i -= 1;
    }
}

/// `MansionGrid`.
struct Mansion {
    base: Grid,
    third: Grid,
    floor_rooms: [Grid; 3],
    entrance_x: i32,
    entrance_y: i32,
}

impl Mansion {
    fn new(random: &mut impl Random) -> Self {
        let (ex, ey) = (7, 4);
        let mut base = Grid::new(11, 11, 5);
        base.fill(ex, ey, ex + 1, ey + 1, 3);
        base.fill(ex - 1, ey, ex - 1, ey + 1, 2);
        base.fill(ex + 2, ey - 2, ex + 3, ey + 3, 5);
        base.fill(ex + 1, ey - 2, ex + 1, ey - 1, 1);
        base.fill(ex + 1, ey + 2, ex + 1, ey + 3, 1);
        base.set(ex - 1, ey - 1, 1);
        base.set(ex - 1, ey + 2, 1);
        base.fill(0, 0, 11, 1, 5);
        base.fill(0, 9, 11, 11, 5);
        recursive_corridor(random, &mut base, ex, ey - 2, Dir::West, 6);
        recursive_corridor(random, &mut base, ex, ey + 3, Dir::West, 6);
        recursive_corridor(random, &mut base, ex - 2, ey - 1, Dir::West, 3);
        recursive_corridor(random, &mut base, ex - 2, ey + 2, Dir::West, 3);
        while clean_edges(&mut base) {}
        let mut floor_rooms = [
            Grid::new(11, 11, 5),
            Grid::new(11, 11, 5),
            Grid::new(11, 11, 5),
        ];
        identify_rooms(random, &base, &mut floor_rooms[0]);
        identify_rooms(random, &base, &mut floor_rooms[1]);
        floor_rooms[0].fill(ex + 1, ey, ex + 1, ey + 1, ROOM_CORRIDOR_FLAG);
        floor_rooms[1].fill(ex + 1, ey, ex + 1, ey + 1, ROOM_CORRIDOR_FLAG);
        let third = Grid::new(base.width, base.height, 5);
        let mut m = Self {
            base,
            third,
            floor_rooms,
            entrance_x: ex,
            entrance_y: ey,
        };
        m.setup_third_floor(random);
        let third = m.third.clone();
        identify_rooms(random, &third, &mut m.floor_rooms[2]);
        m
    }

    fn is_room_id(&self, x: i32, y: i32, floor: usize, room_id: i32) -> bool {
        (self.floor_rooms[floor].get(x, y) & ROOM_ID_MASK) == room_id
    }

    fn room_1x2_direction(&self, x: i32, y: i32, floor: usize, room_id: i32) -> Option<Dir> {
        Dir::HORIZONTAL.into_iter().find(|d| {
            let s = d.step();
            self.is_room_id(x + s.0, y + s.2, floor, room_id)
        })
    }

    fn setup_third_floor(&mut self, random: &mut impl Random) {
        let mut potential = Vec::new();
        for y in 0..self.third.height {
            for x in 0..self.third.width {
                let data = self.floor_rooms[1].get(x, y);
                if (data & ROOM_TYPE_MASK) == ROOM_1X2 && (data & ROOM_DOOR_FLAG) == ROOM_DOOR_FLAG
                {
                    potential.push((x, y));
                }
            }
        }
        if potential.is_empty() {
            let (w, h) = (self.third.width, self.third.height);
            self.third.fill(0, 0, w, h, 5);
            return;
        }
        let (rx, ry) = potential[random.next_int_bounded(potential.len() as i32) as usize];
        let room_data = self.floor_rooms[1].get(rx, ry);
        self.floor_rooms[1].set(rx, ry, room_data | ROOM_STAIRS_FLAG);
        let dir = self
            .room_1x2_direction(rx, ry, 1, room_data & ROOM_ID_MASK)
            .expect("комната 1x2 без второй половины");
        let (ex, ey) = (rx + dir.step().0, ry + dir.step().2);
        for y in 0..self.third.height {
            for x in 0..self.third.width {
                if !is_house(&self.base, x, y) {
                    self.third.set(x, y, 5);
                } else if x == rx && y == ry {
                    self.third.set(x, y, 3);
                } else if x == ex && y == ey {
                    self.third.set(x, y, 3);
                    self.floor_rooms[2].set(x, y, ROOM_CORRIDOR_FLAG);
                }
            }
        }
        let mut corridors = Vec::new();
        for d in Dir::HORIZONTAL {
            let s = d.step();
            if self.third.get(ex + s.0, ey + s.2) == 0 {
                corridors.push(d);
            }
        }
        if corridors.is_empty() {
            let (w, h) = (self.third.width, self.third.height);
            self.third.fill(0, 0, w, h, 5);
            self.floor_rooms[1].set(rx, ry, room_data);
        } else {
            let d = corridors[random.next_int_bounded(corridors.len() as i32) as usize];
            let s = d.step();
            recursive_corridor(random, &mut self.third, ex + s.0, ey + s.2, d, 4);
            while clean_edges(&mut self.third) {}
        }
    }
}

fn recursive_corridor(
    random: &mut impl Random,
    grid: &mut Grid,
    x: i32,
    y: i32,
    heading: Dir,
    depth: i32,
) {
    if depth <= 0 {
        return;
    }
    let h = heading.step();
    grid.set(x, y, 1);
    grid.set_if(x + h.0, y + h.2, 0, 1);
    for _ in 0..8 {
        let next = from_2d(random.next_int_bounded(4));
        if next != heading.opposite() && (next != Dir::East || !random.next_bool()) {
            let (nx, ny) = (x + h.0, y + h.2);
            let n = next.step();
            if grid.get(nx + n.0, ny + n.2) == 0 && grid.get(nx + n.0 * 2, ny + n.2 * 2) == 0 {
                recursive_corridor(random, grid, x + h.0 + n.0, y + h.2 + n.2, next, depth - 1);
                break;
            }
        }
    }
    let cw = heading.clockwise().step();
    let ccw = heading.counter_clockwise().step();
    grid.set_if(x + cw.0, y + cw.2, 0, 2);
    grid.set_if(x + ccw.0, y + ccw.2, 0, 2);
    grid.set_if(x + h.0 + cw.0, y + h.2 + cw.2, 0, 2);
    grid.set_if(x + h.0 + ccw.0, y + h.2 + ccw.2, 0, 2);
    grid.set_if(x + h.0 * 2, y + h.2 * 2, 0, 2);
    grid.set_if(x + cw.0 * 2, y + cw.2 * 2, 0, 2);
    grid.set_if(x + ccw.0 * 2, y + ccw.2 * 2, 0, 2);
}

fn clean_edges(grid: &mut Grid) -> bool {
    let mut touched = false;
    for y in 0..grid.height {
        for x in 0..grid.width {
            if grid.get(x, y) != 0 {
                continue;
            }
            let direct = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .filter(|(dx, dy)| is_house(grid, x + dx, y + dy))
                .count();
            if direct >= 3 {
                grid.set(x, y, 2);
                touched = true;
            } else if direct == 2 {
                let diagonal = [(1, 1), (-1, 1), (1, -1), (-1, -1)]
                    .iter()
                    .filter(|(dx, dy)| is_house(grid, x + dx, y + dy))
                    .count();
                if diagonal <= 1 {
                    grid.set(x, y, 2);
                    touched = true;
                }
            }
        }
    }
    touched
}

fn identify_rooms(random: &mut impl Random, from: &Grid, rooms: &mut Grid) {
    let mut positions = Vec::new();
    for y in 0..from.height {
        for x in 0..from.width {
            if from.get(x, y) == 2 {
                positions.push((x, y));
            }
        }
    }
    shuffle(&mut positions, random);
    let mut room_id = 10;
    for (x, y) in positions {
        if rooms.get(x, y) != 0 {
            continue;
        }
        let (mut x0, mut x1, mut y0, mut y1) = (x, x, y, y);
        let mut kind = ROOM_1X1;
        if rooms.get(x + 1, y) == 0
            && rooms.get(x, y + 1) == 0
            && rooms.get(x + 1, y + 1) == 0
            && from.get(x + 1, y) == 2
            && from.get(x, y + 1) == 2
            && from.get(x + 1, y + 1) == 2
        {
            x1 += 1;
            y1 += 1;
            kind = ROOM_2X2;
        } else if rooms.get(x - 1, y) == 0
            && rooms.get(x, y + 1) == 0
            && rooms.get(x - 1, y + 1) == 0
            && from.get(x - 1, y) == 2
            && from.get(x, y + 1) == 2
            && from.get(x - 1, y + 1) == 2
        {
            x0 -= 1;
            y1 += 1;
            kind = ROOM_2X2;
        } else if rooms.get(x - 1, y) == 0
            && rooms.get(x, y - 1) == 0
            && rooms.get(x - 1, y - 1) == 0
            && from.get(x - 1, y) == 2
            && from.get(x, y - 1) == 2
            && from.get(x - 1, y - 1) == 2
        {
            x0 -= 1;
            y0 -= 1;
            kind = ROOM_2X2;
        } else if rooms.get(x + 1, y) == 0 && from.get(x + 1, y) == 2 {
            x1 += 1;
            kind = ROOM_1X2;
        } else if rooms.get(x, y + 1) == 0 && from.get(x, y + 1) == 2 {
            y1 += 1;
            kind = ROOM_1X2;
        } else if rooms.get(x - 1, y) == 0 && from.get(x - 1, y) == 2 {
            x0 -= 1;
            kind = ROOM_1X2;
        } else if rooms.get(x, y - 1) == 0 && from.get(x, y - 1) == 2 {
            y0 -= 1;
            kind = ROOM_1X2;
        }
        let mut door_x = if random.next_bool() { x0 } else { x1 };
        let mut door_y = if random.next_bool() { y0 } else { y1 };
        let mut door_flag = ROOM_DOOR_FLAG;
        if !from.edges_to(door_x, door_y, CORRIDOR) {
            door_x = if door_x == x0 { x1 } else { x0 };
            door_y = if door_y == y0 { y1 } else { y0 };
            if !from.edges_to(door_x, door_y, CORRIDOR) {
                door_y = if door_y == y0 { y1 } else { y0 };
                if !from.edges_to(door_x, door_y, CORRIDOR) {
                    door_x = if door_x == x0 { x1 } else { x0 };
                    door_y = if door_y == y0 { y1 } else { y0 };
                    if !from.edges_to(door_x, door_y, CORRIDOR) {
                        door_flag = 0;
                        door_x = x0;
                        door_y = y0;
                    }
                }
            }
        }
        for ry in y0..=y1 {
            for rx in x0..=x1 {
                if rx == door_x && ry == door_y {
                    rooms.set(rx, ry, ROOM_ORIGIN_FLAG | door_flag | kind | room_id);
                } else {
                    rooms.set(rx, ry, kind | room_id);
                }
            }
        }
        room_id += 1;
    }
}

/// Часть-шаблон особняка до загрузки шаблона.
struct Part {
    name: String,
    position: Pos,
    rotation: Rotation,
    mirror: Mirror,
}

/// `FloorRoomCollection`: первый этаж отдельно, второй и третий одинаковы.
struct Rooms {
    first: bool,
}

impl Rooms {
    fn pick(random: &mut impl Random, prefix: &str, n: i32) -> String {
        format!("{prefix}{}", random.next_int_bounded(n) + 1)
    }

    fn room_1x1(&self, r: &mut impl Random) -> String {
        Self::pick(r, if self.first { "1x1_a" } else { "1x1_b" }, 5)
    }

    fn room_1x1_secret(&self, r: &mut impl Random) -> String {
        Self::pick(r, "1x1_as", 4)
    }

    fn side_entrance(&self, r: &mut impl Random, stairs: bool) -> String {
        if self.first {
            Self::pick(r, "1x2_a", 9)
        } else if stairs {
            "1x2_c_stairs".to_string()
        } else {
            Self::pick(r, "1x2_c", 4)
        }
    }

    fn front_entrance(&self, r: &mut impl Random, stairs: bool) -> String {
        if self.first {
            Self::pick(r, "1x2_b", 5)
        } else if stairs {
            "1x2_d_stairs".to_string()
        } else {
            Self::pick(r, "1x2_d", 5)
        }
    }

    fn room_1x2_secret(&self, r: &mut impl Random) -> String {
        Self::pick(
            r,
            if self.first { "1x2_s" } else { "1x2_se" },
            if self.first { 2 } else { 1 },
        )
    }

    fn room_2x2(&self, r: &mut impl Random) -> String {
        if self.first {
            Self::pick(r, "2x2_a", 4)
        } else {
            Self::pick(r, "2x2_b", 5)
        }
    }

    fn room_2x2_secret(&self) -> String {
        "2x2_s1".to_string()
    }
}

/// `PlacementData`.
struct Placement {
    position: Pos,
    rotation: Rotation,
    wall: &'static str,
}

struct Placer<'a, R: Random> {
    random: &'a mut R,
    parts: Vec<Part>,
    start_x: i32,
    start_y: i32,
}

impl<R: Random> Placer<'_, R> {
    fn push(&mut self, name: &str, position: Pos, rotation: Rotation) {
        self.push_mirrored(name, position, rotation, Mirror::None);
    }

    fn push_mirrored(&mut self, name: &str, position: Pos, rotation: Rotation, mirror: Mirror) {
        self.parts.push(Part {
            name: name.to_string(),
            position,
            rotation,
            mirror,
        });
    }

    fn create_mansion(&mut self, origin: Pos, rotation: Rotation, m: &Mansion) {
        let mut data = Placement {
            position: origin,
            rotation,
            wall: "wall_flat",
        };
        self.entrance(&mut data);
        let mut second = Placement {
            position: above(data.position, 8),
            rotation: data.rotation,
            wall: "wall_window",
        };
        self.start_x = m.entrance_x + 1;
        self.start_y = m.entrance_y + 1;
        let (end_x, end_y) = (m.entrance_x + 1, m.entrance_y);
        let (sx, sy) = (self.start_x, self.start_y);
        self.traverse_outer_walls(&mut data, &m.base, Dir::South, sx, sy, end_x, end_y);
        self.traverse_outer_walls(&mut second, &m.base, Dir::South, sx, sy, end_x, end_y);
        let mut third_data = Placement {
            position: above(data.position, 19),
            rotation: data.rotation,
            wall: "wall_window",
        };
        let mut done = false;
        let mut y = 0;
        while y < m.third.height && !done {
            let mut x = m.third.width - 1;
            while x >= 0 && !done {
                if is_house(&m.third, x, y) {
                    third_data.position = rel(
                        third_data.position,
                        rotate_dir(Dir::South, rotation),
                        8 + (y - self.start_y) * 8,
                    );
                    third_data.position = rel(
                        third_data.position,
                        rotate_dir(Dir::East, rotation),
                        (x - self.start_x) * 8,
                    );
                    self.traverse_wall_piece(&mut third_data);
                    self.traverse_outer_walls(&mut third_data, &m.third, Dir::South, x, y, x, y);
                    done = true;
                }
                x -= 1;
            }
            y += 1;
        }
        self.create_roof(above(origin, 16), rotation, &m.base, Some(&m.third));
        self.create_roof(above(origin, 27), rotation, &m.third, None);
        let collections = [
            Rooms { first: true },
            Rooms { first: false },
            Rooms { first: false },
        ];
        for floor in 0..3usize {
            let floor_origin = above(origin, 8 * floor as i32 + if floor == 2 { 3 } else { 0 });
            let rooms = &m.floor_rooms[floor];
            let grid = if floor == 2 { &m.third } else { &m.base };
            let south_piece = if floor == 0 {
                "carpet_south_1"
            } else {
                "carpet_south_2"
            };
            let west_piece = if floor == 0 {
                "carpet_west_1"
            } else {
                "carpet_west_2"
            };
            let south = rotate_dir(Dir::South, rotation);
            let east = rotate_dir(Dir::East, rotation);
            let west = rotate_dir(Dir::West, rotation);
            let north = rotate_dir(Dir::North, rotation);
            for y in 0..grid.height {
                for x in 0..grid.width {
                    if grid.get(x, y) != 1 {
                        continue;
                    }
                    let mut pos = rel(floor_origin, south, 8 + (y - self.start_y) * 8);
                    pos = rel(pos, east, (x - self.start_x) * 8);
                    self.push("corridor_floor", pos, rotation);
                    if grid.get(x, y - 1) == 1 || (rooms.get(x, y - 1) & ROOM_CORRIDOR_FLAG) != 0 {
                        self.push("carpet_north", above(rel(pos, east, 1), 1), rotation);
                    }
                    if grid.get(x + 1, y) == 1 || (rooms.get(x + 1, y) & ROOM_CORRIDOR_FLAG) != 0 {
                        self.push(
                            "carpet_east",
                            above(rel(rel(pos, south, 1), east, 5), 1),
                            rotation,
                        );
                    }
                    if grid.get(x, y + 1) == 1 || (rooms.get(x, y + 1) & ROOM_CORRIDOR_FLAG) != 0 {
                        self.push(south_piece, rel(rel(pos, south, 5), west, 1), rotation);
                    }
                    if grid.get(x - 1, y) == 1 || (rooms.get(x - 1, y) & ROOM_CORRIDOR_FLAG) != 0 {
                        self.push(west_piece, rel(rel(pos, west, 1), north, 1), rotation);
                    }
                }
            }
            let wall_piece = if floor == 0 {
                "indoors_wall_1"
            } else {
                "indoors_wall_2"
            };
            let door_piece = if floor == 0 {
                "indoors_door_1"
            } else {
                "indoors_door_2"
            };
            for y in 0..grid.height {
                for x in 0..grid.width {
                    let mut third_start = floor == 2 && grid.get(x, y) == 3;
                    if grid.get(x, y) != 2 && !third_start {
                        continue;
                    }
                    let room_data = rooms.get(x, y);
                    let room_type = room_data & ROOM_TYPE_MASK;
                    let room_id = room_data & ROOM_ID_MASK;
                    third_start = third_start && (room_data & ROOM_CORRIDOR_FLAG) != 0;
                    let mut door_dirs = Vec::new();
                    if (room_data & ROOM_DOOR_FLAG) != 0 {
                        for d in Dir::HORIZONTAL {
                            let s = d.step();
                            if grid.get(x + s.0, y + s.2) == 1 {
                                door_dirs.push(d);
                            }
                        }
                    }
                    let door_dir = if !door_dirs.is_empty() {
                        Some(
                            door_dirs
                                [self.random.next_int_bounded(door_dirs.len() as i32) as usize],
                        )
                    } else if (room_data & ROOM_ORIGIN_FLAG) != 0 {
                        Some(Dir::Up)
                    } else {
                        None
                    };
                    let mut room_pos = rel(floor_origin, south, 8 + (y - self.start_y) * 8);
                    room_pos = rel(room_pos, east, -1 + (x - self.start_x) * 8);
                    if is_house(grid, x - 1, y) && !m.is_room_id(x - 1, y, floor, room_id) {
                        let name = if door_dir == Some(Dir::West) {
                            door_piece
                        } else {
                            wall_piece
                        };
                        self.push(name, room_pos, rotation);
                    }
                    if grid.get(x + 1, y) == 1 && !third_start {
                        let pos = rel(room_pos, east, 8);
                        let name = if door_dir == Some(Dir::East) {
                            door_piece
                        } else {
                            wall_piece
                        };
                        self.push(name, pos, rotation);
                    }
                    if is_house(grid, x, y + 1) && !m.is_room_id(x, y + 1, floor, room_id) {
                        let pos = rel(rel(room_pos, south, 7), east, 7);
                        let name = if door_dir == Some(Dir::South) {
                            door_piece
                        } else {
                            wall_piece
                        };
                        self.push(name, pos, add(rotation, Rotation::Clockwise90));
                    }
                    if grid.get(x, y - 1) == 1 && !third_start {
                        let pos = rel(rel(room_pos, north, 1), east, 7);
                        let name = if door_dir == Some(Dir::North) {
                            door_piece
                        } else {
                            wall_piece
                        };
                        self.push(name, pos, add(rotation, Rotation::Clockwise90));
                    }
                    if room_type == ROOM_1X1 {
                        self.add_room_1x1(room_pos, rotation, door_dir, &collections[floor]);
                    } else if room_type == ROOM_1X2 && door_dir.is_some() {
                        // Нет второй половины — ванильный `roomDir == null`, ни одна ветка не сработает.
                        if let Some(room_dir) = m.room_1x2_direction(x, y, floor, room_id) {
                            let stairs = (room_data & ROOM_STAIRS_FLAG) != 0;
                            self.add_room_1x2(
                                room_pos,
                                rotation,
                                room_dir,
                                door_dir.unwrap(),
                                &collections[floor],
                                stairs,
                            );
                        }
                    } else if room_type == ROOM_2X2
                        && door_dir.is_some()
                        && door_dir != Some(Dir::Up)
                    {
                        let door = door_dir.unwrap();
                        let mut room_dir = door.clockwise();
                        let s = room_dir.step();
                        if !m.is_room_id(x + s.0, y + s.2, floor, room_id) {
                            room_dir = room_dir.opposite();
                        }
                        self.add_room_2x2(room_pos, rotation, room_dir, door, &collections[floor]);
                    } else if room_type == ROOM_2X2 && door_dir == Some(Dir::Up) {
                        let pos = rel(room_pos, east, 1);
                        let name = collections[floor].room_2x2_secret();
                        self.push_mirrored(&name, pos, rotation, Mirror::None);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn traverse_outer_walls(
        &mut self,
        data: &mut Placement,
        grid: &Grid,
        mut direction: Dir,
        start_x: i32,
        start_y: i32,
        end_x: i32,
        end_y: i32,
    ) {
        let (mut gx, mut gy) = (start_x, start_y);
        let start_direction = direction;
        loop {
            let s = direction.step();
            let ccw = direction.counter_clockwise().step();
            if !is_house(grid, gx + s.0, gy + s.2) {
                self.traverse_turn(data);
                direction = direction.clockwise();
                if gx != end_x || gy != end_y || start_direction != direction {
                    self.traverse_wall_piece(data);
                }
            } else if is_house(grid, gx + s.0, gy + s.2)
                && is_house(grid, gx + s.0 + ccw.0, gy + s.2 + ccw.2)
            {
                self.traverse_inner_turn(data);
                gx += s.0;
                gy += s.2;
                direction = direction.counter_clockwise();
            } else {
                gx += s.0;
                gy += s.2;
                if gx != end_x || gy != end_y || start_direction != direction {
                    self.traverse_wall_piece(data);
                }
            }
            if gx == end_x && gy == end_y && start_direction == direction {
                break;
            }
        }
    }

    fn create_roof(
        &mut self,
        origin: Pos,
        rotation: Rotation,
        grid: &Grid,
        above_grid: Option<&Grid>,
    ) {
        let south = rotate_dir(Dir::South, rotation);
        let east = rotate_dir(Dir::East, rotation);
        let west = rotate_dir(Dir::West, rotation);
        let north = rotate_dir(Dir::North, rotation);
        let r = |a: Rotation| add(rotation, a);
        let cell = |this: &Self, x: i32, y: i32| {
            rel(
                rel(origin, south, 8 + (y - this.start_y) * 8),
                east,
                (x - this.start_x) * 8,
            )
        };
        for y in 0..grid.height {
            for x in 0..grid.width {
                let position = cell(self, x, y);
                let over = above_grid.is_some_and(|a| is_house(a, x, y));
                if is_house(grid, x, y) && !over {
                    self.push("roof", above(position, 3), rotation);
                    if !is_house(grid, x + 1, y) {
                        self.push("roof_front", rel(position, east, 6), rotation);
                    }
                    if !is_house(grid, x - 1, y) {
                        let p = rel(rel(position, east, 0), south, 7);
                        self.push("roof_front", p, r(Rotation::Clockwise180));
                    }
                    if !is_house(grid, x, y - 1) {
                        self.push(
                            "roof_front",
                            rel(position, west, 1),
                            r(Rotation::Counterclockwise90),
                        );
                    }
                    if !is_house(grid, x, y + 1) {
                        let p = rel(rel(position, east, 6), south, 6);
                        self.push("roof_front", p, r(Rotation::Clockwise90));
                    }
                }
            }
        }
        if let Some(above_grid) = above_grid {
            for y in 0..grid.height {
                for x in 0..grid.width {
                    let position = cell(self, x, y);
                    let over = is_house(above_grid, x, y);
                    if !(is_house(grid, x, y) && over) {
                        continue;
                    }
                    if !is_house(grid, x + 1, y) {
                        self.push("small_wall", rel(position, east, 7), rotation);
                    }
                    if !is_house(grid, x - 1, y) {
                        let p = rel(rel(position, west, 1), south, 6);
                        self.push("small_wall", p, r(Rotation::Clockwise180));
                    }
                    if !is_house(grid, x, y - 1) {
                        let p = rel(rel(position, west, 0), north, 1);
                        self.push("small_wall", p, r(Rotation::Counterclockwise90));
                    }
                    if !is_house(grid, x, y + 1) {
                        let p = rel(rel(position, east, 6), south, 7);
                        self.push("small_wall", p, r(Rotation::Clockwise90));
                    }
                    if !is_house(grid, x + 1, y) {
                        if !is_house(grid, x, y - 1) {
                            let p = rel(rel(position, east, 7), north, 2);
                            self.push("small_wall_corner", p, rotation);
                        }
                        if !is_house(grid, x, y + 1) {
                            let p = rel(rel(position, east, 8), south, 7);
                            self.push("small_wall_corner", p, r(Rotation::Clockwise90));
                        }
                    }
                    if !is_house(grid, x - 1, y) {
                        if !is_house(grid, x, y - 1) {
                            let p = rel(rel(position, west, 2), north, 1);
                            self.push("small_wall_corner", p, r(Rotation::Counterclockwise90));
                        }
                        if !is_house(grid, x, y + 1) {
                            let p = rel(rel(position, west, 1), south, 8);
                            self.push("small_wall_corner", p, r(Rotation::Clockwise180));
                        }
                    }
                }
            }
        }
        for y in 0..grid.height {
            for x in 0..grid.width {
                let position = cell(self, x, y);
                let over = above_grid.is_some_and(|a| is_house(a, x, y));
                if !(is_house(grid, x, y) && !over) {
                    continue;
                }
                if !is_house(grid, x + 1, y) {
                    let p2 = rel(position, east, 6);
                    if !is_house(grid, x, y + 1) {
                        self.push("roof_corner", rel(p2, south, 6), rotation);
                    } else if is_house(grid, x + 1, y + 1) {
                        self.push("roof_inner_corner", rel(p2, south, 5), rotation);
                    }
                    if !is_house(grid, x, y - 1) {
                        self.push("roof_corner", p2, r(Rotation::Counterclockwise90));
                    } else if is_house(grid, x + 1, y - 1) {
                        let p3 = rel(rel(position, east, 9), north, 2);
                        self.push("roof_inner_corner", p3, r(Rotation::Clockwise90));
                    }
                }
                if !is_house(grid, x - 1, y) {
                    let p2 = rel(rel(position, east, 0), south, 0);
                    if !is_house(grid, x, y + 1) {
                        self.push("roof_corner", rel(p2, south, 6), r(Rotation::Clockwise90));
                    } else if is_house(grid, x - 1, y + 1) {
                        let p3 = rel(rel(p2, south, 8), west, 3);
                        self.push("roof_inner_corner", p3, r(Rotation::Counterclockwise90));
                    }
                    if !is_house(grid, x, y - 1) {
                        self.push("roof_corner", p2, r(Rotation::Clockwise180));
                    } else if is_house(grid, x - 1, y - 1) {
                        self.push(
                            "roof_inner_corner",
                            rel(p2, south, 1),
                            r(Rotation::Clockwise180),
                        );
                    }
                }
            }
        }
    }

    fn entrance(&mut self, data: &mut Placement) {
        let west = rotate_dir(Dir::West, data.rotation);
        self.push("entrance", rel(data.position, west, 9), data.rotation);
        data.position = rel(data.position, rotate_dir(Dir::South, data.rotation), 16);
    }

    fn traverse_wall_piece(&mut self, data: &mut Placement) {
        let pos = rel(data.position, rotate_dir(Dir::East, data.rotation), 7);
        self.push(data.wall, pos, data.rotation);
        data.position = rel(data.position, rotate_dir(Dir::South, data.rotation), 8);
    }

    fn traverse_turn(&mut self, data: &mut Placement) {
        data.position = rel(data.position, rotate_dir(Dir::South, data.rotation), -1);
        self.push("wall_corner", data.position, data.rotation);
        data.position = rel(data.position, rotate_dir(Dir::South, data.rotation), -7);
        data.position = rel(data.position, rotate_dir(Dir::West, data.rotation), -6);
        data.rotation = add(data.rotation, Rotation::Clockwise90);
    }

    fn traverse_inner_turn(&mut self, data: &mut Placement) {
        data.position = rel(data.position, rotate_dir(Dir::South, data.rotation), 6);
        data.position = rel(data.position, rotate_dir(Dir::East, data.rotation), 8);
        data.rotation = add(data.rotation, Rotation::Counterclockwise90);
    }

    fn add_room_1x1(
        &mut self,
        room_pos: Pos,
        rotation: Rotation,
        door: Option<Dir>,
        rooms: &Rooms,
    ) {
        let mut piece_rot = Rotation::None;
        let mut name = rooms.room_1x1(self.random);
        if door != Some(Dir::East) {
            match door {
                Some(Dir::North) => piece_rot = add(piece_rot, Rotation::Counterclockwise90),
                Some(Dir::West) => piece_rot = add(piece_rot, Rotation::Clockwise180),
                Some(Dir::South) => piece_rot = add(piece_rot, Rotation::Clockwise90),
                _ => name = rooms.room_1x1_secret(self.random),
            }
        }
        let offset = crate::features::template::zero_position_with_transform(
            (1, 0, 0),
            Mirror::None,
            piece_rot,
            7,
            7,
        );
        piece_rot = add(piece_rot, rotation);
        let (ox, oz) = rotation.rotate_xz((offset.0, offset.2));
        let pos = (room_pos.0 + ox, room_pos.1, room_pos.2 + oz);
        self.push(&name, pos, piece_rot);
    }

    fn add_room_1x2(
        &mut self,
        room_pos: Pos,
        rotation: Rotation,
        room_dir: Dir,
        door_dir: Dir,
        rooms: &Rooms,
        stairs: bool,
    ) {
        let east = rotate_dir(Dir::East, rotation);
        let south = rotate_dir(Dir::South, rotation);
        let west = rotate_dir(Dir::West, rotation);
        let north = rotate_dir(Dir::North, rotation);
        let r = |a: Rotation| add(rotation, a);
        use Dir::{East as E, North as N, South as S, Up as U, West as W};
        match (door_dir, room_dir) {
            (E, S) => {
                let pos = rel(room_pos, east, 1);
                let name = rooms.side_entrance(self.random, stairs);
                self.push(&name, pos, rotation);
            }
            (E, N) => {
                let pos = rel(rel(room_pos, east, 1), south, 6);
                let name = rooms.side_entrance(self.random, stairs);
                self.push_mirrored(&name, pos, rotation, Mirror::LeftRight);
            }
            (W, N) => {
                let pos = rel(rel(room_pos, east, 7), south, 6);
                let name = rooms.side_entrance(self.random, stairs);
                self.push(&name, pos, r(Rotation::Clockwise180));
            }
            (W, S) => {
                let pos = rel(room_pos, east, 7);
                let name = rooms.side_entrance(self.random, stairs);
                self.push_mirrored(&name, pos, rotation, Mirror::FrontBack);
            }
            (S, E) => {
                let pos = rel(room_pos, east, 1);
                let name = rooms.side_entrance(self.random, stairs);
                self.push_mirrored(&name, pos, r(Rotation::Clockwise90), Mirror::LeftRight);
            }
            (S, W) => {
                let pos = rel(room_pos, east, 7);
                let name = rooms.side_entrance(self.random, stairs);
                self.push(&name, pos, r(Rotation::Clockwise90));
            }
            (N, W) => {
                let pos = rel(rel(room_pos, east, 7), south, 6);
                let name = rooms.side_entrance(self.random, stairs);
                self.push_mirrored(&name, pos, r(Rotation::Clockwise90), Mirror::FrontBack);
            }
            (N, E) => {
                let pos = rel(rel(room_pos, east, 1), south, 6);
                let name = rooms.side_entrance(self.random, stairs);
                self.push(&name, pos, r(Rotation::Counterclockwise90));
            }
            (S, N) => {
                let pos = rel(rel(room_pos, east, 1), north, 8);
                let name = rooms.front_entrance(self.random, stairs);
                self.push(&name, pos, rotation);
            }
            (N, S) => {
                let pos = rel(rel(room_pos, east, 7), south, 14);
                let name = rooms.front_entrance(self.random, stairs);
                self.push(&name, pos, r(Rotation::Clockwise180));
            }
            (W, E) => {
                let pos = rel(room_pos, east, 15);
                let name = rooms.front_entrance(self.random, stairs);
                self.push(&name, pos, r(Rotation::Clockwise90));
            }
            (E, W) => {
                let pos = rel(rel(room_pos, west, 7), south, 6);
                let name = rooms.front_entrance(self.random, stairs);
                self.push(&name, pos, r(Rotation::Counterclockwise90));
            }
            (U, E) => {
                let pos = rel(room_pos, east, 15);
                let name = rooms.room_1x2_secret(self.random);
                self.push(&name, pos, r(Rotation::Clockwise90));
            }
            (U, S) => {
                let pos = rel(rel(room_pos, east, 1), north, 0);
                let name = rooms.room_1x2_secret(self.random);
                self.push(&name, pos, rotation);
            }
            _ => {}
        }
    }

    fn add_room_2x2(
        &mut self,
        room_pos: Pos,
        rotation: Rotation,
        room_dir: Dir,
        door_dir: Dir,
        rooms: &Rooms,
    ) {
        let (mut east, mut south) = (0, 0);
        let mut rot = rotation;
        let mut mirror = Mirror::None;
        use Dir::{East as E, North as N, South as S, West as W};
        match (door_dir, room_dir) {
            (E, S) => east = -7,
            (E, N) => {
                east = -7;
                south = 6;
                mirror = Mirror::LeftRight;
            }
            (N, E) => {
                east = 1;
                south = 14;
                rot = add(rotation, Rotation::Counterclockwise90);
            }
            (N, W) => {
                east = 7;
                south = 14;
                rot = add(rotation, Rotation::Counterclockwise90);
                mirror = Mirror::LeftRight;
            }
            (S, W) => {
                east = 7;
                south = -8;
                rot = add(rotation, Rotation::Clockwise90);
            }
            (S, E) => {
                east = 1;
                south = -8;
                rot = add(rotation, Rotation::Clockwise90);
                mirror = Mirror::LeftRight;
            }
            (W, N) => {
                east = 15;
                south = 6;
                rot = add(rotation, Rotation::Clockwise180);
            }
            (W, S) => {
                east = 15;
                mirror = Mirror::FrontBack;
            }
            _ => {}
        }
        let pos = rel(
            rel(room_pos, rotate_dir(Dir::East, rotation), east),
            rotate_dir(Dir::South, rotation),
            south,
        );
        let name = rooms.room_2x2(self.random);
        self.push_mirrored(&name, pos, rot, mirror);
    }
}

/// `WoodlandMansionStructure.findGenerationPoint`.
pub fn find_generation_point(ctx: &mut GenContext) -> Option<Stub> {
    let rotation = Rotation::random(&mut ctx.random);
    let (mut offset_x, mut offset_z) = (5, 5);
    match rotation {
        Rotation::Clockwise90 => offset_x = -5,
        Rotation::Clockwise180 => {
            offset_x = -5;
            offset_z = -5;
        }
        Rotation::Counterclockwise90 => offset_z = -5,
        Rotation::None => {}
    }
    let (block_x, block_z) = (ctx.min_block_x() + 7, ctx.min_block_z() + 7);
    let y = ctx.lowest_y_at(block_x, block_z, offset_x, offset_z);
    if y < 60 {
        return None;
    }
    let start = (block_x, y, block_z);
    Some(Stub {
        position: start,
        build: Box::new(move |ctx, out| {
            let mansion = Mansion::new(&mut ctx.random);
            let mut placer = Placer {
                random: &mut ctx.random,
                parts: Vec::new(),
                start_x: 0,
                start_y: 0,
            };
            placer.create_mansion(start, rotation, &mansion);
            for part in placer.parts {
                let id = format!("minecraft:woodland_mansion/{}", part.name);
                let template = ctx.generator.template(&id);
                out.add(Piece::template(
                    "wmp",
                    0,
                    &template,
                    &id,
                    part.position,
                    part.rotation,
                    part.mirror,
                    (0, 0, 0),
                    TemplateExtra::None,
                ));
            }
        }),
    })
}
