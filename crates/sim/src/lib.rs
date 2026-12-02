//! Authoritative world simulation for one zone.
//!
//! The simulation knows nothing about sockets or time sources: the server
//! feeds it orders and calls [`World::tick`] at a fixed rate. That keeps it
//! deterministic and unit-testable, and lets the same code run in bots and
//! offline tools.

use std::collections::{HashMap, HashSet};

use phoenix_protocol::{CombatEvent, EntityId, EntityState, Vec3};

/// Tunables for a zone. Distances are in metres, speeds in metres per second,
/// times in seconds.
#[derive(Debug, Clone, Copy)]
pub struct ZoneConfig {
    /// The zone spans `-half_extent..=half_extent` on X and Y.
    pub half_extent: f32,
    pub move_speed: f32,
    /// Side length of an interest-grid cell. Entities see everything in their
    /// own cell and the eight around it, so this is roughly the view radius.
    pub cell_size: f32,
    pub max_hp: u32,
    /// Melee reach. Attackers chase their target until within this distance.
    pub attack_range: f32,
    pub attack_damage: u32,
    /// Time between auto-attacks.
    pub attack_interval: f32,
    pub respawn_delay: f32,
    pub respawn_point: Vec3,
}

impl Default for ZoneConfig {
    fn default() -> Self {
        Self {
            half_extent: 2048.0,
            move_speed: 6.0,
            cell_size: 64.0,
            max_hp: 100,
            attack_range: 2.5,
            attack_damage: 10,
            attack_interval: 1.0,
            respawn_delay: 5.0,
            respawn_point: Vec3::ZERO,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Order {
    Idle,
    /// Click-to-move toward a ground point.
    MoveTo(Vec3),
    /// Click-to-attack: chase into range, then auto-attack.
    Attack(EntityId),
}

#[derive(Debug, Clone)]
struct Entity {
    pos: Vec3,
    order: Order,
    last_input_seq: u32,
    cell: Cell,
    hp: u32,
    /// Seconds until the next auto-attack is allowed.
    attack_cooldown: f32,
    /// Seconds until respawn; `Some` exactly while the entity is dead.
    respawn_in: Option<f32>,
}

type Cell = (i32, i32);

pub struct World {
    cfg: ZoneConfig,
    tick: u64,
    next_id: EntityId,
    entities: HashMap<EntityId, Entity>,
    grid: HashMap<Cell, HashSet<EntityId>>,
    events: Vec<CombatEvent>,
}

impl World {
    pub fn new(cfg: ZoneConfig) -> Self {
        Self {
            cfg,
            tick: 0,
            next_id: 1,
            entities: HashMap::new(),
            grid: HashMap::new(),
            events: Vec::new(),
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
                order: Order::Idle,
                last_input_seq: 0,
                cell,
                hp: self.cfg.max_hp,
                attack_cooldown: 0.0,
                respawn_in: None,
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
    /// stops on arrival. Non-finite targets are ignored; targets are clamped
    /// to the zone.
    ///
    /// Movement is a straight line for now; navmesh pathfinding replaces it
    /// once the world has terrain and obstacles.
    pub fn move_to(&mut self, id: EntityId, seq: u32, target: Vec3) {
        if !(target.x.is_finite() && target.y.is_finite() && target.z.is_finite()) {
            return;
        }
        let target = self.clamp(target);
        self.give_order(id, seq, Order::MoveTo(target));
    }

    /// Click-to-attack. Ignored for self-targets and unknown or dead targets.
    pub fn attack(&mut self, id: EntityId, seq: u32, target: EntityId) {
        if target == id || !self.is_alive(target) {
            return;
        }
        self.give_order(id, seq, Order::Attack(target));
    }

    /// Cancels any move or attack order, leaving the entity where it stands.
    pub fn stop(&mut self, id: EntityId, seq: u32) {
        self.give_order(id, seq, Order::Idle);
    }

    /// Orders older than the last one applied are ignored, and the dead take
    /// no orders.
    fn give_order(&mut self, id: EntityId, seq: u32, order: Order) {
        if let Some(e) = self.entities.get_mut(&id) {
            if seq >= e.last_input_seq && e.respawn_in.is_none() {
                e.last_input_seq = seq;
                e.order = order;
            }
        }
    }

    pub fn destination(&self, id: EntityId) -> Option<Vec3> {
        match self.entities.get(&id)?.order {
            Order::MoveTo(p) => Some(p),
            _ => None,
        }
    }

    pub fn target(&self, id: EntityId) -> Option<EntityId> {
        match self.entities.get(&id)?.order {
            Order::Attack(t) => Some(t),
            _ => None,
        }
    }

    pub fn last_input_seq(&self, id: EntityId) -> Option<u32> {
        self.entities.get(&id).map(|e| e.last_input_seq)
    }

    pub fn position(&self, id: EntityId) -> Option<Vec3> {
        self.entities.get(&id).map(|e| e.pos)
    }

    pub fn hp(&self, id: EntityId) -> Option<u32> {
        self.entities.get(&id).map(|e| e.hp)
    }

    pub fn is_alive(&self, id: EntityId) -> bool {
        self.entities
            .get(&id)
            .is_some_and(|e| e.respawn_in.is_none())
    }

    /// Combat events produced since the last call.
    pub fn drain_events(&mut self) -> Vec<CombatEvent> {
        std::mem::take(&mut self.events)
    }

    /// Advances the world by one fixed step of `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        self.tick += 1;
        let step = self.cfg.move_speed * dt;

        // Entities act in id order so results never depend on hash order.
        let mut ids: Vec<EntityId> = self.entities.keys().copied().collect();
        ids.sort_unstable();

        for &id in &ids {
            self.tick_timers(id, dt);
        }
        for &id in &ids {
            let Some(e) = self.entities.get(&id) else {
                continue;
            };
            if e.respawn_in.is_some() {
                continue;
            }
            match e.order {
                Order::Idle => {}
                Order::MoveTo(dest) => {
                    let (pos, arrived) = step_toward(e.pos, dest, step, 0.0);
                    self.relocate(id, pos);
                    if arrived {
                        self.entities.get_mut(&id).unwrap().order = Order::Idle;
                    }
                }
                Order::Attack(target) => self.tick_attack(id, target, step),
            }
        }
    }

    fn tick_timers(&mut self, id: EntityId, dt: f32) {
        let respawn_point = self.clamp(self.cfg.respawn_point);
        let max_hp = self.cfg.max_hp;
        let e = self.entities.get_mut(&id).unwrap();
        e.attack_cooldown = (e.attack_cooldown - dt).max(0.0);
        let Some(left) = e.respawn_in else { return };
        if left - dt > 0.0 {
            e.respawn_in = Some(left - dt);
            return;
        }
        e.respawn_in = None;
        e.hp = max_hp;
        e.attack_cooldown = 0.0;
        self.relocate(id, respawn_point);
        self.events.push(CombatEvent::Respawned {
            id,
            pos: respawn_point,
        });
    }

    fn tick_attack(&mut self, id: EntityId, target: EntityId, step: f32) {
        let Some(target_pos) = self
            .entities
            .get(&target)
            .filter(|t| t.respawn_in.is_none())
            .map(|t| t.pos)
        else {
            // Target died or left: drop the order.
            self.entities.get_mut(&id).unwrap().order = Order::Idle;
            return;
        };
        let e = &self.entities[&id];
        if distance(e.pos, target_pos) > self.cfg.attack_range {
            let (pos, _) = step_toward(e.pos, target_pos, step, self.cfg.attack_range);
            self.relocate(id, pos);
            return;
        }
        if e.attack_cooldown > 0.0 {
            return;
        }
        self.entities.get_mut(&id).unwrap().attack_cooldown = self.cfg.attack_interval;

        let damage = self.cfg.attack_damage;
        let respawn_delay = self.cfg.respawn_delay;
        let t = self.entities.get_mut(&target).unwrap();
        t.hp = t.hp.saturating_sub(damage);
        let hp_left = t.hp;
        self.events.push(CombatEvent::Hit {
            attacker: id,
            target,
            damage,
            hp_left,
        });
        if hp_left == 0 {
            t.respawn_in = Some(respawn_delay);
            t.order = Order::Idle;
            self.events.push(CombatEvent::Died {
                id: target,
                killer: id,
            });
        }
    }

    /// Everything `viewer` can see, itself included, sorted by id.
    pub fn visible_from(&self, viewer: EntityId) -> Vec<EntityState> {
        let mut out: Vec<EntityState> = self
            .visible_ids(viewer)
            .map(|id| {
                let e = &self.entities[&id];
                EntityState {
                    id,
                    pos: e.pos,
                    hp: e.hp,
                    max_hp: self.cfg.max_hp,
                    target: match e.order {
                        Order::Attack(t) => Some(t),
                        _ => None,
                    },
                }
            })
            .collect();
        out.sort_by_key(|s| s.id);
        out
    }

    /// The ids `viewer` can see: its own interest cell and the eight around it.
    pub fn visible_ids(&self, viewer: EntityId) -> impl Iterator<Item = EntityId> + '_ {
        let centre = self.entities.get(&viewer).map(|v| v.cell);
        centre
            .into_iter()
            .flat_map(|(cx, cy)| {
                (-1..=1).flat_map(move |dx| (-1..=1).map(move |dy| (cx + dx, cy + dy)))
            })
            .filter_map(|cell| self.grid.get(&cell))
            .flatten()
            .copied()
    }

    fn relocate(&mut self, id: EntityId, pos: Vec3) {
        let cell = self.cell_of(pos);
        let e = self.entities.get_mut(&id).unwrap();
        e.pos = pos;
        let old = std::mem::replace(&mut e.cell, cell);
        if old != cell {
            self.remove_from_cell(id, old);
            self.grid.entry(cell).or_default().insert(id);
        }
    }

    fn clamp(&self, p: Vec3) -> Vec3 {
        let h = self.cfg.half_extent;
        Vec3::new(p.x.clamp(-h, h), p.y.clamp(-h, h), p.z)
    }

    fn cell_of(&self, p: Vec3) -> Cell {
        (
            (p.x / self.cfg.cell_size).floor() as i32,
            (p.y / self.cfg.cell_size).floor() as i32,
        )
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

fn distance(a: Vec3, b: Vec3) -> f32 {
    let (dx, dy, dz) = (b.x - a.x, b.y - a.y, b.z - a.z);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Moves `from` up to `step` toward `to`, stopping `stop_short` short of it.
/// Returns the new position and whether it got there.
fn step_toward(from: Vec3, to: Vec3, step: f32, stop_short: f32) -> (Vec3, bool) {
    let dist = distance(from, to);
    let travel = dist - stop_short;
    if travel <= step {
        if stop_short == 0.0 {
            return (to, true);
        }
        let k = travel.max(0.0) / dist;
        return (
            Vec3::new(
                from.x + (to.x - from.x) * k,
                from.y + (to.y - from.y) * k,
                from.z + (to.z - from.z) * k,
            ),
            true,
        );
    }
    let k = step / dist;
    (
        Vec3::new(
            from.x + (to.x - from.x) * k,
            from.y + (to.y - from.y) * k,
            from.z + (to.z - from.z) * k,
        ),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        World::new(ZoneConfig {
            half_extent: 100.0,
            move_speed: 10.0,
            cell_size: 10.0,
            max_hp: 30,
            attack_range: 2.0,
            attack_damage: 10,
            attack_interval: 1.0,
            respawn_delay: 3.0,
            respawn_point: Vec3::new(-50.0, -50.0, 0.0),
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

    #[test]
    fn attacker_chases_into_range_then_hits_on_cooldown() {
        let mut w = world();
        let a = w.spawn(Vec3::ZERO);
        let b = w.spawn(Vec3::new(7.0, 0.0, 0.0));
        w.attack(a, 1, b);
        w.tick(0.5); // walks 5 m, now exactly in range (2 m short of b)
        assert_eq!(w.position(a), Some(Vec3::new(5.0, 0.0, 0.0)));
        assert_eq!(w.hp(b), Some(30));
        w.tick(0.5); // in range: first hit
        assert_eq!(w.hp(b), Some(20));
        w.tick(0.5); // cooldown
        assert_eq!(w.hp(b), Some(20));
        w.tick(0.5);
        assert_eq!(w.hp(b), Some(10));
        assert_eq!(
            w.drain_events(),
            vec![
                CombatEvent::Hit {
                    attacker: a,
                    target: b,
                    damage: 10,
                    hp_left: 20
                },
                CombatEvent::Hit {
                    attacker: a,
                    target: b,
                    damage: 10,
                    hp_left: 10
                },
            ]
        );
    }

    #[test]
    fn kill_clears_orders_and_target_respawns_at_full_hp() {
        let mut w = world();
        let a = w.spawn(Vec3::ZERO);
        let b = w.spawn(Vec3::new(1.0, 0.0, 0.0));
        w.attack(b, 1, a); // b fights back first...
        w.attack(a, 1, b);
        for _ in 0..3 {
            w.tick(1.0);
        }
        // a acts first each tick (lower id), so it lands the third, fatal hit.
        assert!(!w.is_alive(b));
        assert_eq!(w.hp(a), Some(10));
        assert!(w
            .drain_events()
            .contains(&CombatEvent::Died { id: b, killer: a }));
        w.tick(1.0);
        assert_eq!(w.target(a), None, "attacker drops a dead target");
        w.move_to(b, 2, Vec3::new(9.0, 9.0, 0.0));
        assert_eq!(w.destination(b), None, "the dead take no orders");
        w.attack(a, 2, b);
        assert_eq!(w.target(a), None, "cannot target the dead");
        w.tick(1.0);
        w.tick(1.0);
        assert!(w.is_alive(b));
        assert_eq!(w.hp(b), Some(30));
        assert_eq!(w.position(b), Some(Vec3::new(-50.0, -50.0, 0.0)));
        assert!(
            matches!(w.drain_events().as_slice(), [CombatEvent::Respawned { id, .. }] if *id == b)
        );
    }

    #[test]
    fn cannot_attack_self_and_move_order_cancels_attack() {
        let mut w = world();
        let a = w.spawn(Vec3::ZERO);
        let b = w.spawn(Vec3::new(1.0, 0.0, 0.0));
        w.attack(a, 1, a);
        assert_eq!(w.target(a), None);
        w.attack(a, 2, b);
        w.move_to(a, 3, Vec3::new(-10.0, 0.0, 0.0));
        w.tick(1.0);
        assert_eq!(w.hp(b), Some(30));
        assert_eq!(w.target(a), None);
    }
}
