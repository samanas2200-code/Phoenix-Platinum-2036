# Game client

Placeholder for the game client. Current plan: an Unreal Engine 5 project used
for prototyping (see [ADR 0001](../docs/adr/0001-engine-and-server-stack.md)).

The client never decides game outcomes. It:

1. Connects to a zone server and speaks `crates/protocol` (port the message
   types to C++ and keep `PROTOCOL_VERSION` in sync).
2. Uses a top-down camera with click-to-move: it sends the clicked ground
   point as `MoveTo { seq, target }`.
3. Predicts its own movement locally and reconciles against `ack_seq` in
   each `Snapshot`.
4. Interpolates other entities between snapshots.
5. Supports running 3 copies at once: a low-resource mode throttles frame
   rate and effects when the window is unfocused.
6. Hosts the in-game macro editor; macros send ordinary protocol messages.

Large binary assets will need Git LFS before the first Unreal project is
committed.
