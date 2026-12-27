//! Interaction entities (vanilla `Interaction`): invisible boxes servers
//! put over display entities and other props so they can be clicked. They
//! draw nothing; the client only needs their box for the crosshair, and
//! whether a use swings the arm.

use std::collections::HashMap;

use glam::DVec3;

use crate::entity::MetaValue;
use crate::entity::components::LookDirection;
use crate::entity::glide::Gait;
use crate::entity::prop::Prop;
use crate::physics::aabb::Aabb;

/// `Interaction.DATA_WIDTH_ID`, `DATA_HEIGHT_ID` and `DATA_RESPONSE_ID`.
const WIDTH: u8 = 8;
const HEIGHT: u8 = 9;
const RESPONSE: u8 = 10;

pub struct Interaction {
    pub prop: Prop,
    /// `EntityDimensions.scalable(width, height)`: the box is centred on the
    /// position in x and z and stands on it.
    pub width: f32,
    pub height: f32,
    /// `getResponse`: a use swings the arm (`SUCCESS`) rather than only
    /// consuming the click (`CONSUME`).
    pub response: bool,
}

impl Interaction {
    pub fn bounding_box(&self) -> Aabb {
        Aabb::from_center(
            self.prop.at.position,
            f64::from(self.width) * 0.5,
            f64::from(self.height) * 0.5,
        )
    }
}

#[derive(Default)]
pub struct InteractionStore {
    pub entities: HashMap<i32, Interaction>,
}

impl InteractionStore {
    pub fn spawn(&mut self, id: i32, position: DVec3, look: LookDirection) {
        // The entity type's own 1 x 1 until the data says otherwise.
        self.entities.insert(
            id,
            Interaction {
                prop: Prop::new(position, look, Gait::Jump),
                width: 1.0,
                height: 1.0,
                response: false,
            },
        );
    }

    pub fn apply_entity_data(&mut self, id: i32, index: u8, value: MetaValue) {
        let Some(e) = self.entities.get_mut(&id) else {
            return;
        };
        match (index, value) {
            (WIDTH, MetaValue::Float(w)) => e.width = w,
            (HEIGHT, MetaValue::Float(h)) => e.height = h,
            (RESPONSE, MetaValue::Bool(r)) => e.response = r,
            _ => {}
        }
    }

    pub fn remove(&mut self, ids: &[i32]) {
        for id in ids {
            self.entities.remove(id);
        }
    }

    pub fn clear(&mut self) {
        self.entities.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_follows_the_synced_size() {
        let mut store = InteractionStore::default();
        store.spawn(7, DVec3::new(10.0, 65.0, -3.0), LookDirection::default());
        store.apply_entity_data(7, WIDTH, MetaValue::Float(2.0));
        store.apply_entity_data(7, HEIGHT, MetaValue::Float(0.5));
        store.apply_entity_data(7, RESPONSE, MetaValue::Bool(true));
        let e = &store.entities[&7];
        assert!(e.response);
        let aabb = e.bounding_box();
        assert_eq!(aabb.min, DVec3::new(9.0, 65.0, -4.0));
        assert_eq!(aabb.max, DVec3::new(11.0, 65.5, -2.0));
    }
}
