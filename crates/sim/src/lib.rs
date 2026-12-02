//! Authoritative world simulation for one zone.
//!
//! The simulation knows nothing about sockets or time sources: the server
//! feeds it inputs and calls [`World::tick`] at a fixed rate. That keeps it
//! deterministic and unit-testable, and lets the same code run in bots and
//! offline tools.

use std::collections::{HashMap, HashSet};

use phoenix_protocol::{EntityId, EntityState, Vec3};

/// Tunables for a zone. Distances are in metres, speeds in metres per second.
#[derive(Debug, Clone, Copy)]
pub struct ZoneConfig {
    /// The zone spans `-half_extent..=half_extent` on X and Y.
    pub half_extent: f32,
    pub move_speed: f32,
    /// Side length of an interest-grid cell. Entities see everything in their
    /// own cell and the eight around it, so this is roughly the view radius.
    pub cell_size: f32,
}

impl Default for ZoneConfig {
    fn default() -> Self {
        Self {
            half_extent: 2048.0,
            move_speed: 6.0,
            cell_size: 64.0,
        }
    }
}

#[derive(Debug, Clone)]
struct Entity {
    pos: Vec3,
    /// Where a click-to-move order is taking this entity, if anywhere.
    dest: Option<Vec3>,
    last_input_seq: u32,
    cell: Cell,
}

type Cell = (i32, i32);

pub struct World {
    cfg: ZoneConfig,
    tick: u64,
    next_id: EntityId,
    entities: HashMap<EntityId, Entity>,
    grid: HashMap<Cell, HashSet<EntityId>>,
}

impl World {
    pub fn new(cfg: ZoneConfig) -> Self {
        Self {
            cfg,
            tick: 0,
            next_id: 1,
            entities: HashMap::new(),
            grid: HashMap::new(),
        }
    }

    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    pub fn spawn(&mut self, pos: Vec3) -> EntityId {
        let id = self.next_id;
        self.next_id += 1;
        let pos = self.clamp(pos);
        let cell = self.cell_of(pos);
        self.entities.insert(
            id,
            Entity {
                pos,
                dest: None,
                last_input_seq: 0,
                cell,
            },
        );
        self.grid.entry(cell).or_default().insert(id);
        id
    }

    pub fn despawn(&mut self, id: EntityId) {
        if let Some(e) = self.entities.remove(&id) {
            self.remove_from_cell(id, e.cell);
        }
    }

    /// Click-to-move: the entity walks toward `target` from the next tick and
    /// stops on arrival. Orders older than the last one applied, and
    /// non-finite targets, are ignored. Targets are clamped to the zone.
    ///
    /// Movement is a straight line for now; navmesh pathfinding replaces it
    /// once the world has terrain and obstacles.
    pub fn move_to(&mut self, id: EntityId, seq: u32, target: Vec3) {
        if !(target.x.is_finite() && target.y.is_finite() && target.z.is_finite()) {
            return;
        }
        let target = self.clamp(target);
        if let Some(e) = self.entities.get_mut(&id) {
            if seq >= e.last_input_seq {
                e.last_input_seq = seq;
                e.dest = Some(target);
            }
        }
    }

    /// Cancels any move order, leaving the entity where it stands.
    pub fn stop(&mut self, id: EntityId, seq: u32) {
        if let Some(e) = self.entities.get_mut(&id) {
            if seq >= e.last_input_seq {
                e.last_input_seq = seq;
                e.dest = None;
            }
        }
    }

    pub fn destination(&self, id: EntityId) -> Option<Vec3> {
        self.entities.get(&id).and_then(|e| e.dest)
    }

    pub fn last_input_seq(&self, id: EntityId) -> Option<u32> {
        self.entities.get(&id).map(|e| e.last_input_seq)
    }

    pub fn position(&self, id: EntityId) -> Option<Vec3> {
        self.entities.get(&id).map(|e| e.pos)
    }

    /// Advances the world by one fixed step of `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        self.tick += 1;
        let step = self.cfg.move_speed * dt;
        let mut moved = Vec::new();
        for (&id, e) in self.entities.iter_mut() {
            let Some(dest) = e.dest else { continue };
            let d = Vec3::new(dest.x - e.pos.x, dest.y - e.pos.y, dest.z - e.pos.z);
            let dist = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt();
            if dist <= step {
                e.pos = dest;
                e.dest = None;
            } else {
                let k = step / dist;
                e.pos = Vec3::new(e.pos.x + d.x * k, e.pos.y + d.y * k, e.pos.z + d.z * k);
            }
            let cell = cell_of(self.cfg.cell_size, e.pos);
            if cell != e.cell {
                moved.push((id, e.cell, cell));
                e.cell = cell;
            }
        }
        for (id, from, to) in moved {
            self.remove_from_cell(id, from);
            self.grid.entry(to).or_default().insert(id);
        }
    }

    /// Everything `viewer` can see, itself included, sorted by id.
    pub fn visible_from(&self, viewer: EntityId) -> Vec<EntityState> {
        let Some(v) = self.entities.get(&viewer) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(ids) = self.grid.get(&(v.cell.0 + dx, v.cell.1 + dy)) {
                    out.extend(ids.iter().map(|&id| EntityState {
                        id,
                        pos: self.entities[&id].pos,
                    }));
                }
            }
        }
        out.sort_by_key(|s| s.id);
        out
    }

    fn clamp(&self, p: Vec3) -> Vec3 {
        let h = self.cfg.half_extent;
        Vec3::new(p.x.clamp(-h, h), p.y.clamp(-h, h), p.z)
    }

    fn cell_of(&self, p: Vec3) -> Cell {
        cell_of(self.cfg.cell_size, p)
    }

    fn remove_from_cell(&mut self, id: EntityId, cell: Cell) {
        if let Some(set) = self.grid.get_mut(&cell) {
            set.remove(&id);
            if set.is_empty() {
                self.grid.remove(&cell);
            }
        }
    }
}

fn cell_of(size: f32, p: Vec3) -> Cell {
    ((p.x / size).floor() as i32, (p.y / size).floor() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        World::new(ZoneConfig {
            half_extent: 100.0,
            move_speed: 10.0,
            cell_size: 10.0,
        })
    }

    #[test]
    fn walks_toward_target_at_capped_speed_and_stops_on_arrival() {
        let mut w = world();
        let id = w.spawn(Vec3::ZERO);
        w.move_to(id, 1, Vec3::new(8.0, 0.0, 0.0));
        w.tick(0.5);
        assert_eq!(w.position(id), Some(Vec3::new(5.0, 0.0, 0.0)));
        w.tick(0.5);
        assert_eq!(w.position(id), Some(Vec3::new(8.0, 0.0, 0.0)));
        assert_eq!(w.destination(id), None);
        w.tick(0.5);
        assert_eq!(w.position(id), Some(Vec3::new(8.0, 0.0, 0.0)));
    }

    #[test]
    fn ignores_stale_and_non_finite_orders() {
        let mut w = world();
        let id = w.spawn(Vec3::ZERO);
        w.move_to(id, 5, Vec3::new(0.0, 50.0, 0.0));
        w.move_to(id, 4, Vec3::new(50.0, 0.0, 0.0));
        w.tick(1.0);
        assert_eq!(w.position(id), Some(Vec3::new(0.0, 10.0, 0.0)));
        w.move_to(id, 6, Vec3::new(f32::NAN, 0.0, 0.0));
        assert_eq!(w.destination(id), Some(Vec3::new(0.0, 50.0, 0.0)));
        assert_eq!(w.last_input_seq(id), Some(5));
    }

    #[test]
    fn stop_cancels_the_order() {
        let mut w = world();
        let id = w.spawn(Vec3::ZERO);
        w.move_to(id, 1, Vec3::new(50.0, 0.0, 0.0));
        w.tick(1.0);
        w.stop(id, 2);
        w.tick(1.0);
        assert_eq!(w.position(id), Some(Vec3::new(10.0, 0.0, 0.0)));
    }

    #[test]
    fn targets_outside_the_zone_are_clamped() {
        let mut w = world();
        let id = w.spawn(Vec3::new(95.0, 0.0, 0.0));
        w.move_to(id, 1, Vec3::new(500.0, 0.0, 0.0));
        w.tick(5.0);
        assert_eq!(w.position(id), Some(Vec3::new(100.0, 0.0, 0.0)));
    }

    #[test]
    fn interest_covers_neighbouring_cells_only() {
        let mut w = world();
        let a = w.spawn(Vec3::new(1.0, 1.0, 0.0));
        let near = w.spawn(Vec3::new(15.0, -5.0, 0.0));
        let far = w.spawn(Vec3::new(50.0, 50.0, 0.0));
        let seen: Vec<_> = w.visible_from(a).iter().map(|s| s.id).collect();
        assert_eq!(seen, vec![a, near]);
        assert!(!seen.contains(&far));
    }

    #[test]
    fn interest_follows_movement_and_despawn() {
        let mut w = world();
        let a = w.spawn(Vec3::new(1.0, 1.0, 0.0));
        let b = w.spawn(Vec3::new(45.0, 1.0, 0.0));
        assert_eq!(w.visible_from(a).len(), 1);
        w.move_to(b, 1, Vec3::new(1.0, 1.0, 0.0));
        w.tick(3.0);
        assert_eq!(w.visible_from(a).len(), 2);
        w.despawn(b);
        assert_eq!(w.visible_from(a).len(), 1);
        assert!(w.visible_from(b).is_empty());
    }
}
