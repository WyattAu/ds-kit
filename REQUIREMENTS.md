# Requirements: ds-kit

## IO lane

Declared per the io-lanes contract (2026-12-13). Lanes: `native-only`,
`io_uring`, `both` (IO behind a trait), `wasm` (pure logic, stdio, clock, fs).

| Crate | Lane | Reason |
|-------|------|--------|
| ds-arena | wasm | Pure arena allocator; no OS interfaces. |
| ds-mpmc | wasm | Lock-free MPMC queue over atomics; no threads or kernel IO in the library. |
| ds-ring | wasm | In-memory ring buffer; no IO. |
