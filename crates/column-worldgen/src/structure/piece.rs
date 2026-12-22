//! Части структур (`StructurePiece`).

use super::bbox::{BoundingBox, Dir};
use crate::features::template::{Mirror, Rotation, Template};

/// Часть структуры: общая часть (`StructurePiece`) и данные вида.
#[derive(Debug, Clone)]
pub struct Piece {
    /// Идентификатор типа в реестре `structure_piece` (в нижнем регистре, без пространства имен).
    pub kind: &'static str,
    pub bbox: BoundingBox,
    pub orientation: Option<Dir>,
    pub gen_depth: i32,
    pub data: PieceData,
}

#[derive(Debug, Clone)]
pub enum PieceData {
    /// Часть без собственного состояния, кроме общих полей.
    Plain,
    /// `ScatteredFeaturePiece`: размеры и сохраненная высота (`-1`, пока не посчитана).
    Scattered {
        width: i32,
        height: i32,
        depth: i32,
        height_position: i32,
        state: ScatteredState,
    },
    /// Часть пула jigsaw.
    Jigsaw(Box<super::jigsaw::JigsawPiece>),
    /// Часть крепости: тип входной двери (0 проем, 1 дверь, 2 решетка, 3 железная) и признаки.
    Stronghold { door: u8, extra: StrongholdExtra },
    /// Часть крепости Нижнего мира: сундук поворота или спавнер (`flag`) и зерно заглушки моста.
    Fortress { flag: bool, seed: i32 },
    /// Часть шахты.
    Mineshaft { mesa: bool, part: MineshaftPart },
    /// Здание океанического монумента: граф комнат и дети.
    Monument(Box<super::monument::MonumentData>),
    /// `TemplateStructurePiece`: шаблон, позиция и параметры размещения.
    Template {
        id: String,
        position: (i32, i32, i32),
        rotation: Rotation,
        mirror: Mirror,
        pivot: (i32, i32, i32),
        extra: TemplateExtra,
    },
}

/// Изменяемое состояние рассыпанной части: признаки "уже поставлено" и накопленные позиции.
#[derive(Debug, Clone, Default)]
pub struct ScatteredState {
    /// Пирамида в пустыне: сундуки по `get2DDataValue`; джунгли: сундук, тайник, ловушки 1 и 2.
    pub flags: [bool; 4],
    /// Позиции возможного подозрительного песка (пирамида).
    pub sand: Vec<(i32, i32, i32)>,
    /// Позиция обрушенной крыши (пирамида).
    pub roof: Option<(i32, i32, i32)>,
}

/// Случайные признаки частей крепости.
#[derive(Debug, Clone)]
pub enum StrongholdExtra {
    None,
    Start,
    Filler,
    Straight {
        left: bool,
        right: bool,
    },
    RoomCrossing {
        kind: i32,
    },
    FiveCrossing {
        left_low: bool,
        left_high: bool,
        right_low: bool,
        right_high: bool,
    },
    Library {
        tall: bool,
    },
    /// `hasPlacedChest` коридора с сундуком.
    ChestCorridor {
        placed: bool,
    },
    /// `hasPlacedSpawner` портальной комнаты.
    PortalRoom {
        spawner: bool,
    },
}

/// Вид части шахты и ее собственные случайные признаки.
#[derive(Debug, Clone)]
pub enum MineshaftPart {
    Room {
        /// Рамки входов дочерних коридоров (`childEntranceBoxes`).
        entrances: Vec<BoundingBox>,
    },
    Corridor {
        has_rails: bool,
        spider: bool,
        /// `hasPlacedSpider`: меняется при постановке и держится между чанками.
        placed_spider: bool,
        num_sections: i32,
    },
    Crossing {
        direction: Dir,
        two_floored: bool,
    },
    Stairs,
}

/// Особенности конкретного вида части на основе шаблона.
#[derive(Debug, Clone)]
pub enum TemplateExtra {
    None,
    Igloo,
    NetherFossil,
    /// Часть города Края: пишет ли она воздух из шаблона поверх мира.
    EndCity {
        overwrite: bool,
    },
    Shipwreck {
        beached: bool,
        height_adjusted: bool,
    },
    OceanRuin {
        integrity: f32,
        cold: bool,
        large: bool,
    },
    RuinedPortal {
        placement: VerticalPlacement,
        properties: PortalProperties,
    },
}

/// `RuinedPortalPiece.VerticalPlacement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalPlacement {
    OnLandSurface,
    PartlyBuried,
    OnOceanFloor,
    InMountain,
    Underground,
    InNether,
}

impl VerticalPlacement {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "on_land_surface" => Self::OnLandSurface,
            "partly_buried" => Self::PartlyBuried,
            "on_ocean_floor" => Self::OnOceanFloor,
            "in_mountain" => Self::InMountain,
            "underground" => Self::Underground,
            "in_nether" => Self::InNether,
            _ => return None,
        })
    }
}

/// `RuinedPortalPiece.Properties`.
#[derive(Debug, Clone, Copy)]
pub struct PortalProperties {
    pub cold: bool,
    pub mossiness: f32,
    pub air_pocket: bool,
    pub overgrown: bool,
    pub vines: bool,
    pub replace_with_blackstone: bool,
}

impl Piece {
    /// `StructurePiece.move`: рамка и (у комнаты шахты) рамки входов.
    pub fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.bbox.move_by(dx, dy, dz);
        if let PieceData::Mineshaft {
            part: MineshaftPart::Room { entrances },
            ..
        } = &mut self.data
        {
            for b in entrances {
                b.move_by(dx, dy, dz);
            }
        }
    }

    /// `StructurePiece.makeBoundingBox`.
    pub fn make_bounding_box(
        x: i32,
        y: i32,
        z: i32,
        direction: Dir,
        width: i32,
        height: i32,
        depth: i32,
    ) -> BoundingBox {
        if direction.is_z_axis() {
            BoundingBox::new(x, y, z, x + width - 1, y + height - 1, z + depth - 1)
        } else {
            BoundingBox::new(x, y, z, x + depth - 1, y + height - 1, z + width - 1)
        }
    }

    /// `ScatteredFeaturePiece`.
    #[allow(clippy::too_many_arguments)]
    pub fn scattered(
        kind: &'static str,
        west: i32,
        floor: i32,
        north: i32,
        width: i32,
        height: i32,
        depth: i32,
        direction: Dir,
    ) -> Self {
        Self {
            kind,
            bbox: Self::make_bounding_box(west, floor, north, direction, width, height, depth),
            orientation: Some(direction),
            gen_depth: 0,
            data: PieceData::Scattered {
                width,
                height,
                depth,
                height_position: -1,
                state: ScatteredState::default(),
            },
        }
    }

    /// `TemplateStructurePiece`: границы по шаблону, ориентация на север.
    #[allow(clippy::too_many_arguments)]
    pub fn template(
        kind: &'static str,
        gen_depth: i32,
        template: &Template,
        id: &str,
        position: (i32, i32, i32),
        rotation: Rotation,
        mirror: Mirror,
        pivot: (i32, i32, i32),
        extra: TemplateExtra,
    ) -> Self {
        let b = template.bounding_box_with(position, rotation, pivot, mirror);
        Self {
            kind,
            bbox: BoundingBox::new(b.min.0, b.min.1, b.min.2, b.max.0, b.max.1, b.max.2),
            orientation: Some(Dir::North),
            gen_depth,
            data: PieceData::Template {
                id: id.to_string(),
                position,
                rotation,
                mirror,
                pivot,
                extra,
            },
        }
    }

    pub fn plain(kind: &'static str, gen_depth: i32, bbox: BoundingBox) -> Self {
        Self {
            kind,
            bbox,
            orientation: None,
            gen_depth,
            data: PieceData::Plain,
        }
    }
}

/// Накопитель частей старта (`StructurePiecesBuilder`).
#[derive(Debug, Default)]
pub struct PiecesBuilder {
    pub pieces: Vec<Piece>,
}

impl PiecesBuilder {
    pub fn add(&mut self, piece: Piece) {
        self.pieces.push(piece);
    }

    pub fn bounding_box(&self) -> BoundingBox {
        let mut it = self.pieces.iter();
        let mut b = it.next().expect("нет частей").bbox;
        for p in it {
            b.encapsulate(&p.bbox);
        }
        b
    }

    pub fn offset_vertically(&mut self, dy: i32) {
        for p in &mut self.pieces {
            p.move_by(0, dy, 0);
        }
    }

    /// `findCollisionPiece`.
    pub fn find_collision(&self, bbox: &BoundingBox) -> Option<usize> {
        self.pieces.iter().position(|p| p.bbox.intersects(bbox))
    }
}
