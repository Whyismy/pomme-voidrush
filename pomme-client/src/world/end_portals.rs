//! The loaded end portal and gateway blocks, and which of their faces the eye
//! sees. A server can lay whole floors of them (Void Rush's Shatterdeep is
//! one, 113,000 at a view distance of 10), so they are kept by section, a bit
//! each, and only the sections in reach are gone through.

use std::collections::{BTreeMap, HashMap};

use glam::DVec3;

use crate::position::{BlockPos, ChunkPos};

/// `BlockEntityRenderer.getViewDistance`, which the end portal's keeps.
const PORTAL_REACH: f64 = 64.0;
/// `TheEndGatewayRenderer.getViewDistance`.
const GATEWAY_REACH: f64 = 256.0;

/// Where an end portal's top and bottom are in its block.
const PORTAL_TOP: f64 = 0.75;
const PORTAL_BOTTOM: f64 = 0.375;

/// The most faces drawn, the nearest sections' first: a floor in reach has
/// 12,900.
pub const MAX_FACES: usize = 1 << 16;

/// The way to the neighbour on each side, in `Direction` order (down, up,
/// north, south, west, east).
const SIDES: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalKind {
    Portal,
    Gateway,
}

impl PortalKind {
    /// What `TheEndPortalRenderer` or `TheEndGatewayRenderer` draws.
    pub fn of(block: &str) -> Option<Self> {
        match block {
            "end_portal" => Some(Self::Portal),
            "end_gateway" => Some(Self::Gateway),
            _ => None,
        }
    }
}

/// A side of a portal block that is to be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortalFace {
    pub pos: BlockPos,
    pub kind: PortalKind,
    /// As a `Direction`'s index.
    pub side: u8,
}

/// A bit per block, by y, z and x.
type Blocks = [[u16; 16]; 16];

#[derive(Default)]
struct Section {
    portals: Blocks,
    gateways: Blocks,
}

#[derive(Default)]
pub struct EndPortals {
    /// Each column's sections that have any, by section y.
    columns: HashMap<ChunkPos, BTreeMap<i32, Box<Section>>>,
}

impl EndPortals {
    pub fn clear(&mut self) {
        self.columns.clear();
    }

    pub fn drop_column(&mut self, column: ChunkPos) {
        self.columns.remove(&column);
    }

    /// What is at `pos` now, of the two.
    pub fn set(&mut self, pos: BlockPos, kind: Option<PortalKind>) {
        let column = ChunkPos::new(pos.x.div_euclid(16), pos.z.div_euclid(16));
        let height = pos.y.div_euclid(16);
        let section = if kind.is_some() {
            let sections = self.columns.entry(column).or_default();
            sections.entry(height).or_default()
        } else {
            let sections = self.columns.get_mut(&column);
            let Some(section) = sections.and_then(|sections| sections.get_mut(&height)) else {
                return;
            };
            section
        };
        let [x, y, z] = [pos.x, pos.y, pos.z].map(|at| at.rem_euclid(16) as usize);
        for (blocks, of) in [
            (&mut section.portals, PortalKind::Portal),
            (&mut section.gateways, PortalKind::Gateway),
        ] {
            let row = &mut blocks[y][z];
            *row = *row & !(1 << x) | u16::from(kind == Some(of)) << x;
        }
    }

    /// The faces turned to `eye` within vanilla's view distances, as its
    /// renderers draw them: an end portal's top or bottom
    /// (`TheEndPortalBlockEntity.shouldRenderFace`), and a gateway's sides
    /// that `is_hidden` doesn't say the block there covers. Sections whose box
    /// (its low and high corners, from the eye) is not `in_view` are left out.
    pub fn faces(
        &self,
        eye: DVec3,
        in_view: impl Fn([f32; 3], [f32; 3]) -> bool,
        is_hidden: impl Fn(BlockPos) -> bool,
    ) -> Vec<PortalFace> {
        let mut near: Vec<(f64, BlockPos, &Section)> = self
            .columns
            .iter()
            .flat_map(|(column, sections)| {
                sections.iter().map(move |(y, section)| {
                    let origin = BlockPos::new(column.x * 16, y * 16, column.z * 16);
                    (distance_to_section(origin, eye), origin, &**section)
                })
            })
            .filter(|(distance, origin, _)| {
                let low = corner(*origin) - eye;
                *distance < GATEWAY_REACH
                    && in_view(
                        low.as_vec3().to_array(),
                        (low + DVec3::splat(16.0)).as_vec3().to_array(),
                    )
            })
            .collect();
        near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

        let mut faces = Vec::new();
        for (distance, origin, section) in near {
            if distance < PORTAL_REACH {
                each_within(&section.portals, origin, eye, PORTAL_REACH, |pos| {
                    let height = eye.y - f64::from(pos.y);
                    let side = match height {
                        h if h > PORTAL_TOP => 1,
                        h if h < PORTAL_BOTTOM => 0,
                        _ => return,
                    };
                    let kind = PortalKind::Portal;
                    faces.push(PortalFace { pos, kind, side });
                });
            }
            each_within(&section.gateways, origin, eye, GATEWAY_REACH, |pos| {
                let from = eye - corner(pos);
                let faces_eye = [
                    from.y < 0.0,
                    from.y > 1.0,
                    from.z < 0.0,
                    from.z > 1.0,
                    from.x < 0.0,
                    from.x > 1.0,
                ];
                for (side, [x, y, z]) in SIDES.into_iter().enumerate() {
                    if faces_eye[side] && !is_hidden(BlockPos::new(pos.x + x, pos.y + y, pos.z + z))
                    {
                        faces.push(PortalFace {
                            pos,
                            kind: PortalKind::Gateway,
                            side: side as u8,
                        });
                    }
                }
            });
            if faces.len() >= MAX_FACES {
                faces.truncate(MAX_FACES);
                break;
            }
        }
        faces
    }
}

fn corner(pos: BlockPos) -> DVec3 {
    DVec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z))
}

/// From `eye` to the nearest point of the section at `origin`.
fn distance_to_section(origin: BlockPos, eye: DVec3) -> f64 {
    let low = corner(origin);
    eye.distance(eye.clamp(low, low + DVec3::splat(16.0)))
}

/// Calls `found` with each of the section's blocks whose middle is closer to
/// `eye` than `reach` (`BlockEntityRenderer.shouldRender`).
fn each_within(
    blocks: &Blocks,
    origin: BlockPos,
    eye: DVec3,
    reach: f64,
    mut found: impl FnMut(BlockPos),
) {
    let to_middle = corner(origin) + DVec3::splat(0.5) - eye;
    for (y, rows) in blocks.iter().enumerate() {
        for (z, row) in rows.iter().enumerate() {
            let mut left = *row;
            while left != 0 {
                let x = left.trailing_zeros();
                left &= left - 1;
                let middle = to_middle + DVec3::new(f64::from(x), y as f64, z as f64);
                if middle.length_squared() < reach * reach {
                    found(BlockPos::new(
                        origin.x + x as i32,
                        origin.y + y as i32,
                        origin.z + z as i32,
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anywhere(_: [f32; 3], _: [f32; 3]) -> bool {
        true
    }

    #[test]
    fn sections_out_of_view_are_left_out() {
        let eye = DVec3::new(0.0, -50.0, 0.0);
        // Looking east: what is wholly to the west is behind.
        let ahead = |_: [f32; 3], high: [f32; 3]| high[0] > 0.0;
        let faces = floor(32).faces(eye, ahead, |_| false);
        assert_eq!(faces.len(), 32 * 64);
        assert!(faces.iter().all(|face| face.pos.x >= 0));
    }

    fn floor(half: i32) -> EndPortals {
        let mut portals = EndPortals::default();
        for x in -half..half {
            for z in -half..half {
                portals.set(BlockPos::new(x, -59, z), Some(PortalKind::Portal));
            }
        }
        portals
    }

    #[test]
    fn a_floor_shows_every_portal_in_reach_and_no_other() {
        let eye = DVec3::new(0.3, -52.0, -0.2);
        let faces = floor(168).faces(eye, anywhere, |_| unreachable!("only gateways are covered"));
        let in_reach = |x: i32, z: i32| {
            let middle = DVec3::new(f64::from(x) + 0.5, -58.5, f64::from(z) + 0.5);
            middle.distance(eye) < 64.0
        };
        let expected = (-168..168)
            .flat_map(|x| (-168..168).map(move |z| (x, z)))
            .filter(|(x, z)| in_reach(*x, *z))
            .count();
        assert_eq!(faces.len(), expected);
        assert!(faces.len() < MAX_FACES);
        assert!(
            faces
                .iter()
                .all(|face| face.side == 1 && in_reach(face.pos.x, face.pos.z))
        );
    }

    #[test]
    fn a_portal_shows_the_side_the_eye_is_on() {
        let portals = floor(1);
        let sides = |y: f64| -> Vec<u8> {
            let faces = portals.faces(DVec3::new(0.0, y, 0.0), anywhere, |_| false);
            faces.iter().map(|face| face.side).collect()
        };
        assert_eq!(sides(-58.2), [1; 4]);
        assert!(sides(-58.5).is_empty());
        assert_eq!(sides(-58.7), [0; 4]);
    }

    #[test]
    fn a_gateway_shows_what_its_neighbours_leave_open() {
        let mut portals = EndPortals::default();
        let gateway = BlockPos::new(-1, 70, 20);
        portals.set(gateway, Some(PortalKind::Gateway));
        let eye = DVec3::new(100.0, 80.0, 0.0);
        let sides = |portals: &EndPortals, covered: BlockPos| -> Vec<u8> {
            let faces = portals.faces(eye, anywhere, |pos| pos == covered);
            faces.iter().map(|face| face.side).collect()
        };
        assert_eq!(sides(&portals, gateway), [1, 2, 5]);
        assert_eq!(sides(&portals, BlockPos::new(-1, 71, 20)), [2, 5]);
        portals.set(gateway, None);
        assert!(sides(&portals, gateway).is_empty());
    }

    #[test]
    fn a_column_that_unloads_takes_its_portals_along() {
        let mut portals = floor(16);
        portals.drop_column(ChunkPos::new(-1, 0));
        let faces = portals.faces(DVec3::new(0.0, -50.0, 0.0), anywhere, |_| false);
        assert_eq!(faces.len(), 3 * 256);
        assert!(!faces.iter().any(|face| face.pos.x < 0 && face.pos.z >= 0));
    }

    #[test]
    fn the_nearest_are_kept_when_there_are_too_many() {
        let mut portals = EndPortals::default();
        for y in 0..12 {
            for x in -60..60 {
                for z in -60..60 {
                    portals.set(BlockPos::new(x, y, z), Some(PortalKind::Portal));
                }
            }
        }
        let eye = DVec3::new(0.0, 20.0, 0.0);
        let faces = portals.faces(eye, anywhere, |_| false);
        assert_eq!(faces.len(), MAX_FACES);
        let under = |face: &&PortalFace| (face.pos.x, face.pos.z) == (0, 0);
        assert_eq!(faces.iter().filter(under).count(), 12);
    }
}
