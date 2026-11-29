# baud-xkb's fixtures

- `keymap-*.xkb` and `oracle-*.txt`: the keymap texts and the library's answers over them, written by
  `tools/baud-oracle`'s `baud-oracle xkb` (`tests/oracle.rs` says how).
- `x11-<name>.{map,names,controls,atoms}`: the replies an X server sent for `keymap-<name>.xkb`, read by
  `tests/oracle_x11.rs`. Captured 2026-11-27 from Xwayland 24.1.15 under a headless compositor. The keymap was
  loaded with `xkbcomp -w 10 keymap-<name>.xkb $DISPLAY` (xkbcomp 1.5.0, libX11 1.8.14), and then
  `cargo run -p baud-xkb --example capture_x11 -- tests/fixtures <name>` captured the replies.
  `x11-<name>.upload` is what that xkbcomp printed. `x11-<name>.unresolved` lists the cells holding a keysym it
  could not name, which the server holds as NoSymbol.
