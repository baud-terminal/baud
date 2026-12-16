# baud
baud is a public terminal emulator for macOS and Linux. Of `.ai/`, only the team files are committed: each
seat's CLAUDE.md and seat.toml. Handoffs, boards and every `.claude/` folder stay out of git.

## Teams and sessions
- lead (baud-lead): staffing, budgets past product's, and every message to head.
- delivery: product (baud-delivery-product) and release (baud-delivery-release).
- architecture: chief (baud-architecture-chief) and domain (baud-architecture-domain).
- engineering (baud-engineering-<member>): core, gpu, render, measure, image-codec, linux-desktop, terminal-security, vt-protocol.
- productivity: flow and dashboard-design (baud-productivity-<member>).

## Who leads whom
- head leads baud-lead. baud-lead leads every baud seat.
- product sets the order of work and each row's budget; engineers take their next row from product.

## Channels
- A technical question goes to an architect: domain first, chief if domain is parked.
- Order, budget and acceptance go to product.
- Staffing, a second raise, a block, or anything for the owner goes to baud-lead, with one recommendation.
- Finished work goes from an engineer to release, with its gate log.
- A message points to a file; it doesn't repeat it. No acks.

## Where things are
- The board: `.ai/teams/board.md`.
- Each seat's hand-off and history: `<team>/<member>/handoff.md`.
