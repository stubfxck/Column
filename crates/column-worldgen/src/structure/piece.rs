//! Части структур (`StructurePiece`).

use super::bbox::{BoundingBox, Dir};

/// Часть структуры: общая часть (`StructurePiece`) и данные вида.
#[derive(Debug, Clone)]
pub struct Piece {
    /// Идентификатор типа в реестре `structure_piece` (в нижнем регистре, без пространства имён).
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
    /// `ScatteredFeaturePiece`: размеры и сохранённая высота (`-1` — ещё не посчитана).
    Scattered {
        width: i32,
        height: i32,
        depth: i32,
        height_position: i32,
    },
}

impl Piece {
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
            p.bbox.move_by(0, dy, 0);
        }
    }

    /// `findCollisionPiece`.
    pub fn find_collision(&self, bbox: &BoundingBox) -> Option<usize> {
        self.pieces.iter().position(|p| p.bbox.intersects(bbox))
    }
}
