//! Phoenix wire protocol.
//!
//! Every message on a connection is a frame: a little-endian `u32` byte length
//! followed by a bincode-encoded [`ClientMsg`] or [`ServerMsg`]. The Unreal
//! client will carry a hand-written C++ port of these types, so keep them
//! plain (no generics, no maps) and bump [`PROTOCOL_VERSION`] on any change.

use bytes::{Buf, BufMut, BytesMut};
use serde::{Deserialize, Serialize};

/// Bumped whenever a message layout changes. Clients with a different version
/// are rejected during the handshake.
pub const PROTOCOL_VERSION: u32 = 3;

/// Frames larger than this are treated as a protocol violation.
pub const MAX_FRAME_LEN: usize = 64 * 1024;

/// Server simulation rate. Snapshots go out once per tick.
pub const TICK_HZ: u32 = 20;

pub type EntityId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

/// Messages a client sends to the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First message on every connection.
    Hello {
        protocol_version: u32,
        auth_token: String,
    },
    /// Click-to-move: walk to `target` (a point the player clicked on the
    /// ground). The server owns speed and pathing; `seq` increases with every
    /// order so stale ones are dropped and snapshots can acknowledge them.
    MoveTo {
        seq: u32,
        target: Vec3,
    },
    /// Cancel the current move or attack order.
    Stop {
        seq: u32,
    },
    /// Click-to-attack: chase `target` into range and auto-attack it until it
    /// dies or another order replaces this one.
    Attack {
        seq: u32,
        target: EntityId,
    },
    Ping {
        nonce: u64,
    },
    Goodbye,
}

/// Messages the server sends to a client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome {
        entity_id: EntityId,
        tick_hz: u32,
    },
    Rejected {
        reason: String,
    },
    /// Everything this client can currently see. `ack_seq` is the last input
    /// the server applied, for client-side prediction reconciliation.
    Snapshot {
        tick: u64,
        ack_seq: u32,
        entities: Vec<EntityState>,
        /// Combat events since the previous snapshot that involve something
        /// this client can see.
        events: Vec<CombatEvent>,
    },
    Pong {
        nonce: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EntityState {
    pub id: EntityId,
    pub pos: Vec3,
    pub hp: u32,
    pub max_hp: u32,
    /// What this entity is attacking, so clients can draw target lines and
    /// face the right way.
    pub target: Option<EntityId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum CombatEvent {
    Hit {
        attacker: EntityId,
        target: EntityId,
        damage: u32,
        hp_left: u32,
    },
    Died {
        id: EntityId,
        killer: EntityId,
    },
    Respawned {
        id: EntityId,
        pos: Vec3,
    },
}

#[derive(Debug)]
pub enum FrameError {
    TooLarge(usize),
    Decode(bincode::Error),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes exceeds {MAX_FRAME_LEN}"),
            FrameError::Decode(e) => write!(f, "malformed frame: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Appends one length-prefixed frame holding `msg` to `out`.
pub fn encode<T: Serialize>(msg: &T, out: &mut BytesMut) -> Result<(), FrameError> {
    let body = bincode::serialize(msg).map_err(FrameError::Decode)?;
    if body.len() > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(body.len()));
    }
    out.reserve(4 + body.len());
    out.put_u32_le(body.len() as u32);
    out.put_slice(&body);
    Ok(())
}

/// Takes one complete frame off the front of `buf`, if one has fully arrived.
/// Returns `Ok(None)` when more bytes are needed.
pub fn decode<T: for<'de> Deserialize<'de>>(buf: &mut BytesMut) -> Result<Option<T>, FrameError> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    buf.advance(4);
    let body = buf.split_to(len);
    bincode::deserialize(&body)
        .map(Some)
        .map_err(FrameError::Decode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_messages() {
        let msgs = vec![
            ServerMsg::Welcome {
                entity_id: 7,
                tick_hz: TICK_HZ,
            },
            ServerMsg::Snapshot {
                tick: 42,
                ack_seq: 3,
                entities: vec![EntityState {
                    id: 7,
                    pos: Vec3::new(1.0, 2.0, 3.0),
                    hp: 80,
                    max_hp: 100,
                    target: Some(9),
                }],
                events: vec![CombatEvent::Hit {
                    attacker: 7,
                    target: 9,
                    damage: 12,
                    hp_left: 40,
                }],
            },
        ];
        let mut buf = BytesMut::new();
        for m in &msgs {
            encode(m, &mut buf).unwrap();
        }
        for m in &msgs {
            assert_eq!(decode::<ServerMsg>(&mut buf).unwrap().as_ref(), Some(m));
        }
        assert!(buf.is_empty());
    }

    #[test]
    fn waits_for_partial_frames() {
        let mut full = BytesMut::new();
        encode(&ClientMsg::Ping { nonce: 9 }, &mut full).unwrap();
        let mut buf = BytesMut::from(&full[..full.len() - 1]);
        assert!(decode::<ClientMsg>(&mut buf).unwrap().is_none());
        buf.extend_from_slice(&full[full.len() - 1..]);
        assert_eq!(
            decode::<ClientMsg>(&mut buf).unwrap(),
            Some(ClientMsg::Ping { nonce: 9 })
        );
    }

    #[test]
    fn rejects_oversized_frames() {
        let mut buf = BytesMut::new();
        buf.put_u32_le((MAX_FRAME_LEN + 1) as u32);
        assert!(matches!(
            decode::<ClientMsg>(&mut buf),
            Err(FrameError::TooLarge(_))
        ));
    }
}
