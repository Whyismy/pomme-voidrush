//! The cells of a `VoxelShape`. Vanilla cuts a shape up along a grid and stops
//! a box at the next full cell on its way (`VoxelShape.collideX`), even one
//! that is inside of the shape already, like somebody in a boat with their
//! feet in the ground: it goes no further than to the end of its own cell.

use glam::DVec3;

use super::aabb::Aabb;

/// How far from a cut a side may be to lie on it.
const EPSILON: f64 = 1.0e-7;

/// `Shapes.findBits`: into how many equal parts a block is cut for both `min`
/// and `max` to lie on cuts, if up to eight will do.
fn parts(min: f64, max: f64) -> Option<i32> {
    let on_cuts = |&n: &i32| {
        let n = f64::from(n);
        [min * n, max * n]
            .iter()
            .all(|side| (side - side.round()).abs() < EPSILON * n)
    };
    let in_block = min >= -EPSILON && max <= 1.000_000_1;
    [1, 2, 4, 8].into_iter().find(on_cuts).filter(|_| in_block)
}

/// Where the shape of `boxes` in the block at `origin` is cut along each axis:
/// at the sides of a box, or if those all lie on eighths or less at every one
/// of these (`Shapes.create`, `Shapes.or`). That's true of all blocks but an
/// anvil that faces east or west and the head of a piston that faces up.
fn cuts(boxes: &[Aabb], origin: DVec3) -> [Vec<f64>; 3] {
    let mut cuts = [const { Vec::new() }; 3];
    for b in boxes {
        let (min, max) = (b.min - origin, b.max - origin);
        let grid = [0, 1, 2].map(|axis| parts(min[axis], max[axis]));
        for (axis, cuts) in cuts.iter_mut().enumerate() {
            if let ([Some(_), Some(_), Some(_)], Some(n)) = (grid, grid[axis]) {
                cuts.extend((0..=n).map(|i| f64::from(i) / f64::from(n) + origin[axis]));
            } else {
                cuts.extend([b.min[axis], b.max[axis]]);
            }
        }
    }
    cuts
}

/// Adds to the `boxes` of the block at `origin` what stops whoever is inside of
/// them: every part of them that begins or ends at a cut.
pub fn add_cells(boxes: &mut Vec<Aabb>, origin: DVec3) {
    let cuts = cuts(boxes, origin);
    for i in 0..boxes.len() {
        let whole = boxes[i];
        for (axis, cuts) in cuts.iter().enumerate() {
            for &cut in cuts {
                if whole.min[axis] + EPSILON < cut && cut < whole.max[axis] - EPSILON {
                    let (mut before, mut after) = (whole, whole);
                    before.max[axis] = cut;
                    after.min[axis] = cut;
                    boxes.extend([before, after]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::dvec3;

    use super::*;

    fn block(min: [f64; 3], max: [f64; 3]) -> Vec<Aabb> {
        let at = dvec3(4.0, 64.0, -3.0);
        let mut boxes = vec![Aabb::new(DVec3::from(min) + at, DVec3::from(max) + at)];
        add_cells(&mut boxes, at);
        boxes
    }

    /// How far a small box in the block, 0.3 above its floor and with its
    /// middle at `z`, gets on its way by `by`.
    fn way(boxes: &[Aabb], z: f64, by: DVec3) -> DVec3 {
        let me = Aabb::from_center(dvec3(4.5, 64.3, z), 0.1, 0.1);
        boxes.iter().fold(by, |by, b| {
            dvec3(
                b.clip_x_collide(&me, by.x),
                b.clip_y_collide(&me, by.y),
                b.clip_z_collide(&me, by.z),
            )
        })
    }

    /// An extended piston's base is cut in quarters along it, soul sand in
    /// eighths of its height; a whole block isn't cut, nor is a path, whose
    /// sides lie on sixteenths.
    #[test]
    fn whoever_is_inside_a_shape_goes_to_the_end_of_a_cell() {
        let near = |a: DVec3, b: DVec3| (a - b).abs().max_element() < 1.0e-9;
        let base = block([0.0, 0.0, 0.0], [1.0, 1.0, 0.75]);
        let (on, back) = (DVec3::splat(0.3), DVec3::splat(-0.3));
        assert!(near(way(&base, -2.88, on), dvec3(0.3, 0.3, 0.03)));
        assert!(near(way(&base, -2.5, on), on));
        assert!(near(way(&base, -2.5, back), dvec3(-0.3, -0.3, -0.15)));
        let sand = block([0.0, 0.0, 0.0], [1.0, 0.875, 1.0]);
        assert!(near(way(&sand, -2.5, back), dvec3(-0.3, -0.05, -0.3)));
        for height in [1.0, 0.9375] {
            let boxes = block([0.0, 0.0, 0.0], [1.0, height, 1.0]);
            assert_eq!(boxes.len(), 1);
        }
    }

    /// Of a stair's step and its half block each is cut where the other one is.
    #[test]
    fn a_shape_has_one_grid() {
        let mut stairs = vec![
            Aabb::new(DVec3::ZERO, dvec3(1.0, 0.5, 1.0)),
            Aabb::new(dvec3(0.0, 0.5, 0.5), DVec3::ONE),
        ];
        add_cells(&mut stairs, DVec3::ZERO);
        // The lower half in z, the step nowhere.
        assert_eq!(stairs.len(), 4);
        assert!(stairs[2..].iter().all(|b| b.max.y == 0.5));
    }
}
