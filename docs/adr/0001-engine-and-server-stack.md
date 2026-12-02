# ADR 0001: Engine and server stack

- Status: accepted (2026-12-02), with scheduled re-evaluation
- Decided by: Scott

## Context

Phoenix is a flagship MMO with a horizon of roughly ten years. Engines move
fast: whatever is current today will be superseded at least once before
launch. Server code, data and protocol, on the other hand, can live for the
whole life of the game.

## Decision

- **Servers: Rust.** Memory safety without a garbage collector, predictable
  tick times, strong async networking (Tokio), and one language across
  simulation, services and tools.
- **Client: Unreal Engine 5 for prototyping**, behind an engine-neutral
  protocol. Nothing outside `client/` depends on the engine.
- **Protocol: our own** (`crates/protocol`), versioned, plain data types, so
  any engine can speak it with a small port.

## Consequences

- Swapping or upgrading the client engine means rewriting `client/` only.
- The client team maintains a C++ (or other) port of the protocol types; a
  code generator should replace the hand port once the protocol settles.
- Gameplay rules cannot use engine physics or engine-side logic as the source
  of truth; anything authoritative is written in `crates/sim`.
- Revisit the engine choice at the end of Phase 1 and before each major
  content milestone (see ARCHITECTURE.md).
