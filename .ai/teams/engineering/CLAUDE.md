# baud engineering
- **Owns:** baud's code (`crates/`), each member in its area. The builder writes the failing test first and shows it red, then the fix.
- **What drives work:** bytes from the pty and window events. The ingest thread reads and parses; the frame thread builds and presents (`baud-pipeline`). baud-core takes bytes and events and queues effects; it never polls, reads a clock or does I/O.
- **Domain types:** they live in `baud-domain`. A value becomes its type where it enters, at a named seam, and `tools/audit_all.sh` lists the seams.
- **Zero-copy hops:** pty read buffer → parser-borrowed slices → grid cells; grid → borrowed frame build → presenter-leased slices (FrameLease).
- **Layers:** `baud-domain` (types) → `baud-core` (sans-IO) → `baud-pipeline` (threads) → `baud-render`, `baud-present-*` → `baud-wayland`, `baud-x11`, `baud-xkb` → `baud-app` (the edge).
- **Checks:** `tools/scripts/pre-push.sh` and `tools/audit_all.sh`, with `CARGO_BUILD_JOBS=16`. GPU device tests stay held: gates run with the loader not seeing RADV.
- **Hand-off:** a commit goes to release with its gate log; an engineer never lands.
