# baud-x11

**The X11 wire protocol, with its requests, replies, events and errors generated at build time; no libxcb.**

The core protocol and its extensions are generated from the xcb-proto XML descriptions it carries in `protocols/`, which keep their own notices.

It is part of [baud](https://github.com/baud-terminal/baud), a terminal emulator, and is one of
the crates baud is built from. Its API follows baud's needs and may change
in any release.

Licensed under CC BY-NC-SA 4.0 (`LICENSE`); `NOTICE` names the third-party material it carries, each part's licence and where its notice is.
