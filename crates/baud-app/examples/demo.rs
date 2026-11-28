//! **The tour and the trailer, played in baud's window**: a real
//! interactive zsh and real programs at real speed, every command typed
//! into the window key by key. The tour, the film for YouTube, is the
//! storyline's scenes, each narrated, where it has a line, by a `#` line
//! typed at the prompt as a shell comment: baud's own config opened in
//! helix and the plasma trail, the trail changed to liquid by one word
//! saved and baud's live reload, the repository's README read in that
//! helix; baud defined in six languages and a line of emoji in `cat
//! hello.txt`; a word selected, copied and pasted; a file of links, the
//! pointer over one; a photo and the UFO logo drawn by `kitten icat`; the
//! plasma logo played by mpv; ssh into a container on this Mac and its
//! lights, its system card with baud's mark drawn as a picture, btop, and
//! iTerm2's fireworks asked for by a `printf` typed in full; `exit`; the
//! trail turned to the saucer by a `sed` and `clear`; and the
//! repository's address. The trailer, take 2, plays the tour from YouTube
//! in the window with mpv (`session::trailer`). With `--record` the same
//! run films it: the tour as an MP4 for YouTube, the trailer as the
//! README's GIF, each with a file beside it saying where it came from.
//!
//! ```text
//! cargo run --release --example demo              # the tour
//! cargo run --release --example demo -- --dry     # all but the window
//! cargo run --release --example demo -- --headless DIR   # no window, the GIF
//! devenv shell -- cargo run --release --example demo -- \
//!     --record docs/assets/demo/tour.mp4 --forbidden LIST --controls FILE
//! devenv shell -- cargo run --release --example demo -- --trailer \
//!     --tour URL --start T --end T --record docs/assets/demo/trailer.gif \
//!     --forbidden LIST --controls FILE
//! cargo run --example demo -- --verify docs/assets/demo/trailer.gif
//! ```
//!
//! **`--trailer --tour URL --start T --end T`**: take 2, the tour's address
//! on YouTube and the stretch of it to play at its own speed, from the
//! README's jumps to the dial-up's lights, read off a take of the tour.
//! Refused without any of them, or with an address that is not a YouTube
//! video's or a stretch that is not one, before anything is fetched or
//! built: nothing stands in for them. It starts no VM, and needs the
//! network for yt-dlp. With `--record` it makes a GIF, which must pass
//! baud-bench's WCAG 2.3.1 census (`crates/baud-bench/tests/trailer_flashes.rs`)
//! or is removed, and the tour an MP4; each refuses the other's form.
//!
//! Either from the repository's root or from `crates/baud-app/`. macOS only but
//! for `--verify` and `--sound`; on any other system the rest says so and exits
//! non-zero.
//!
//! **What it needs**: nix, which every program comes from, at the nixpkgs
//! revision `tools/scripts/readme-film.sh` pins; network once, for the five open
//! faces it caches; colima and docker, for the container
//! (`demo/container.rs`), whose image the repository's flake makes with
//! nixpkgs' `dockerTools` from packages cache.nixos.org holds, so no Linux
//! builder -- in a VM of its own, colima's profile `baud-demo` in a directory
//! of `/tmp` made for the session, with every CPU of this Mac, deleted with
//! its data and that directory at the end, `~/.colima`, `~/.config/colima`
//! and `~/.ssh/config` neither read nor changed, and refused while such a
//! directory of a session that did not end is there; and for the
//! session itself, Accessibility for the terminal it runs in (System
//! Settings > Privacy & Security > Accessibility), which it checks before
//! posting anything and, missing, names and stops at. `--record` also
//! needs Screen Recording for that terminal (Privacy & Security > Screen &
//! System Audio Recording), checked the same way, and Xcode, whose
//! `swiftc` compiles the recorder.
//!
//! **Which baud**: the current one. It runs `cargo build -p baud` -- the
//! cargo that ran it, in its own profile and target directory, read off
//! where its binary is -- and launches the `baud` that build leaves
//! beside it. A profile given only as `--config` on the command line is
//! not seen by that build.
//!
//! **What it makes**, in a fresh directory in the system's temporary one,
//! by its physical path (`/var` is a symbolic link on macOS, and the shell's
//! working directory must lie under the `HOME` it is given):
//! a scratch home with a `.zshrc` whose prompt is `baud ❯` and whose `ssh`
//! reads the scratch home's ssh config, helix's config, the session's two
//! ssh keys, baud's config at `~/.config/baud/config.toml` -- 14 points,
//! the screen transition on, the window solid (opaque under either
//! appearance, its font and its size not a program's to change), the
//! cursor still with the plasma trail -- and the pinned faces beside it,
//! mpv's config at `~/.config/mpv/mpv.conf` (`scratch::MPV_CONF`), yazi's
//! at `~/.config/yazi/yazi.toml` (`scratch::YAZI_TOML`), which the
//! `.zshrc`'s `YAZI_CONFIG_HOME` names, Chawan's at
//! `~/.config/chawan/config.toml` (`scratch::CHAWAN_TOML`), which its
//! `CHA_DIR` names, `~/bin/demo-open` (`crates/baud-app/examples/demo-open.rs`),
//! and the shell's working directory, `~/baud`, holding `baud`, a copy of
//! the repository at the take's commit -- the README and every file it
//! links to
//! (`scratch::REPO_COPY`), by `git archive HEAD`; the README at that
//! commit and `hello.txt` for the container's home, copied in as it starts
//! (`container::home_files`); and the container's image, streamed by the
//! repository flake's `demo-container` and pinned by its SHA-256.
//! baud is started with
//! nothing of this environment but `HOME`, `ZDOTDIR`, `SHELL`, `PATH`,
//! `LANG`, `TMPDIR`, `NOSYSZSHRC` and its own (`BAUD_GRID`,
//! `BAUD_SCREEN`, `BAUD_MOTION`, `BAUD_SCROLLER`, `BAUD_LOG`,
//! `BAUD_PTYLOG`): no `XDG_*` directory, so neither baud nor helix reads
//! the person's config, and baud finds its own where it looks with none.
//! The grid is 80x24, the window centred on the primary display, with
//! full motion, the overlay scrollbar and a pty log. The directory is
//! removed after a session that ran to its end, and kept otherwise.
//!
//! **What it checks first**, and `--dry` stops after: every program and
//! every face is the pinned one; every character of `hello.txt`, the
//! config, both prompts and the fireworks' request is drawn by baud's own
//! faces or a pinned one, by baud-render's own face table, so no character
//! of those asks the system for a face -- the system tier stands behind
//! every stack and no setting keeps it out; and no file it wrote and no
//! variable baud is given names this machine -- the user, the host, a home
//! or temporary path -- but the scratch directory every path variable must
//! name. Then it prints the plan, with its holds and how long it takes at
//! least. Once the programs have run, every character they printed is
//! checked the same way.
//!
//! **Before it starts the VM**: a main display on a full-screen Space, by
//! `com.apple.spaces`, is refused, as its window would slide in and be refused
//! for moving. The preference may be stale and is a hint: one it cannot read
//! refuses nothing.
//!
//! **Before it plays**: baud's window must keep one frame for half a
//! second, the frame it was first seen at, or it stops: the film holds the
//! launch where the window was first seen. Filmed, the window must also
//! lie wholly on the display the recorder films. `BAUD_SCREEN=primary`
//! opens it there, centred on the primary display, which is CoreGraphics'
//! main display (`[[source: apple-nsscreen-screens]]`,
//! `[[source: apple-cgmaindisplayid]]`), rather than on the display with
//! the key window, where AppKit centres a new one: in one try that was a
//! second display, and in that try the window also moved 9 points by the
//! first prompt, for a reason not reproduced here.
//!
//! **While it plays**: each step waits for the shell's next prompt by
//! counting `OSC 133 ; A` marks in the pty log, baud's shell's and the
//! container's, and each command is checked echoed before its Return;
//! before every key-down, key-up and wheel event, baud must own the
//! frontmost window and be the frontmost application, and a wheel's point
//! must lie in baud's window, or it stops having posted nothing more and
//! exits non-zero. Before each of those too, and before the VM starts,
//! before the window opens and once the film has ended, it refuses a locked
//! screen, a session off the console, secure input held by anything, a main
//! display asleep or not active and a running screen saver, and a state it
//! cannot read as it refuses the state itself: a lock screen sits above the
//! ordinary windows the first check looks at. `--dry` says the session as a
//! line and refuses nothing, and `--headless`, which opens no window and
//! posts nothing, is not asked. At the end the window is closed, the container and its
//! image removed, and the pty log must name nothing of this machine; with
//! `--forbidden LIST --controls FILE` it must also hold nothing LIST
//! forbids (`xtask::forbidden`, a list kept outside the
//! repository, each pattern found in its control first). Ctrl-C stops the
//! session at its next wait, and the container, its image and the
//! session's VM are removed as they are at the end; it exits 130.
//!
//! **`--headless DIR`**: the session with no window, the container
//! running: baud's own test of it (`film::session` in `crates/baud-app/src/`)
//! starts baud's login shell in the working directory told no `PWD`, as the
//! window's is, types every step into it through baud's core but the
//! link's window, which it cannot open, reads the config again when the
//! finale's `sed` changes it, feeds the nine activity lights as the macOS
//! driver does, and fails unless each lights, the trail is plasma through
//! the README's scene, each of its jumps lights a plasma and `clear` the
//! saucer; the last frame of every hold, drawn by baud's
//! CPU renderer on the opaque page, goes into DIR as a PNG. Every frame,
//! 100 a second, goes into DIR as a lossless film, `session.mkv`, and
//! baud-bench's flash census must
//! pass its trails', fireworks' and clear's shots (WCAG 2.3.1); every
//! character the programs printed must be drawn by baud's faces or a
//! pinned one; and no frame's text, as drawn, may show this machine's
//! names, the git e-mail addresses among them, while some frame shows the
//! container's user and host. Then the README's GIF is cut from the film
//! by the tour's scene marks (`demo/readme_gif.rs`), `DIR/session.gif`,
//! encoded by the pinned ffmpeg and gifski, decoded and held to the cut,
//! censused by baud-bench as the trailer is, and written with its
//! provenance file beside it, which `--verify` reads. A tree that differs
//! from its commit is refused, as `--record` refuses it, unless
//! `--allow-dirty`, which the provenance file records: the strip on every
//! frame names the build. `BAUD_SESSION_POINTS` draws at another size and
//! `BAUD_SESSION_WITHOUT` takes a command out, for a perturbation.
//!
//! **`--record OUT.gif`**, with `--trailer`: the README's GIF from one
//! command, filmed as it is made, `--forbidden` and `--controls` required.
//! **`--record OUT.mp4`**, the tour's: the same film as an MP4, with its
//! timeline and its record beside it (`demo/record.rs`), baud built with
//! `--features take`. It refuses a
//! repository whose tree differs from its commit, unless `--allow-dirty`,
//! which the provenance file then records. The recorder,
//! `tools/scripts/trail-record.swift` compiled by Xcode's `swiftc`, films the
//! display, every application already running left out, and baud is
//! launched only once it films, so the GIF opens on the launch, the moment
//! before baud's window appears included: a window can be filmed only once
//! it exists, and in a take of this session baud's was on screen before a
//! capture of it could start. At the end the film is cropped to baud's
//! window, which must not have moved, sampled at 30 frames a second by
//! ffmpeg and encoded by gifski at `--quality 80 --lossy-quality 100
//! --motion-quality 100 --fps 30 --width 1164`, both from the pinned
//! nixpkgs: no cut, no pad, no change of speed. The recorder ends the film
//! at the stop and says where, the film must play to there and no further,
//! and the GIF must run as long as the film. Beside the GIF goes
//! `OUT.gif.provenance.toml`: the commit built and filmed and whether its
//! tree was clean, the command, every step with its time since the launch,
//! the nixpkgs revision and each tool's store path, the SHA-256 of each
//! pinned face, the container's image, the raw film and the GIF, the
//! recorder's and encoder's arguments and the macOS version -- checked,
//! before it is written, to name nothing of this machine. The raw film
//! stays in cargo's target directory, at `demo/<name>.raw.mp4`. With
//! `--dry`, it compiles the recorder; builds the recorder's writer alone,
//! with no capture and no window, and checks that the films it writes, one
//! ending on a still tail, play to the stop and no further and make as
//! many frames as ffmpeg's fps=30 samples from the length it plays; runs
//! the encoder, the provenance file and `--verify` on two seconds of
//! ffmpeg's `testsrc`; and checks that `--verify` refuses the GIF with one
//! byte changed.
//!
//! **`--verify GIF`**: reads the provenance file beside it and checks that
//! the GIF's SHA-256 and length are the recorded ones and that the commit
//! is in this repository; on any system with git and `shasum` or
//! `sha256sum`.
//!
//! **`--sound FFMPEG_BIN TOUR.mp4 TOUR.timeline.tsv PACK/`**: the tour's
//! two soundtracks, `TOUR.silent.mp4` and `TOUR.clicks.mp4` beside it, the
//! clicks from a Mechvibes pack (`demo/sound.rs`); on any system.
//! `tools/scripts/demo-sound.sh` runs it with the pinned ffmpeg.
//!
//! **For a recorder outside**: `--pid-file PATH` gets baud's pid once it is
//! running, `--events PATH` a line per step, seconds since launch first,
//! and `--done PATH` is created when the session ends: 1.5 s before the
//! window closes after a session that ran to its end, and at once after
//! one that stopped.
//!
//! The steps are data: `crates/baud-app/examples/demo/session.rs`.

#![deny(unsafe_code)]

// The modules are in `crates/baud-app/examples/demo/`; a crate root looks for
// them beside itself.

// What the headless run reaches, and that it names no AppKit: the walker
// baud's own tests use (`src/no_appkit.rs`), and the proof that uses it.
#[path = "../tests/support/git.rs"]
mod git;
#[cfg(test)]
#[allow(dead_code, reason = "shared with baud's tests; each uses its part")]
#[path = "../src/no_appkit.rs"]
mod no_appkit;
#[cfg(all(test, target_os = "macos"))]
#[path = "demo/no_window.rs"]
mod no_window;
// What a session showed, of what its programs sent: the bytes the searches
// for this machine's names read, each shell folder report as the title shows
// its folder (`src/undrawn.rs`, `src/folder.rs`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "../src/folder.rs"]
mod folder;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "../src/undrawn.rs"]
mod undrawn;

#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/container.rs"]
mod container;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/film.rs"]
mod film;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/fonts.rs"]
mod fonts;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/guard.rs"]
mod guard;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/keys.rs"]
mod keys;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "demo/mac.rs"]
mod mac;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/names.rs"]
mod names;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/provenance.rs"]
mod provenance;
#[cfg(target_os = "macos")]
#[path = "demo/readme_gif.rs"]
mod readme_gif;
#[cfg(target_os = "macos")]
#[path = "demo/record.rs"]
mod record;
#[cfg(target_os = "macos")]
#[path = "demo/run.rs"]
mod run;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/scratch.rs"]
mod scratch;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/session.rs"]
mod session;
#[path = "demo/sound.rs"]
mod sound;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[path = "demo/timeline.rs"]
mod timeline;

// `--sound` is told apart before anything else runs, and its arm returns
// what the mixer returns: the session, which opens baud's window, is in
// the `Run` arm alone (`sound::tests::sound_never_reaches_the_session`).
#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match sound::mode(&args) {
        sound::Mode::Sound => sound::main(&args),
        sound::Mode::Run => run::main(),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match sound::mode(&args) {
        sound::Mode::Sound => sound::main(&args),
        sound::Mode::Run => other(&args),
    }
}

/// Every other system's demo: `--verify` alone.
#[cfg(not(target_os = "macos"))]
fn other(args: &[String]) -> std::process::ExitCode {
    if let [flag, gif] = args {
        if flag == "--verify" {
            let gif = std::path::Path::new(gif);
            return match provenance::verify(gif, &provenance::repository()) {
                Ok(said) => {
                    for l in said {
                        println!("{l}");
                    }
                    println!(
                        "verified: {} is the GIF its provenance file describes",
                        gif.display()
                    );
                    std::process::ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("demo: {e}");
                    std::process::ExitCode::FAILURE
                }
            };
        }
    }
    eprintln!(
        "demo: the README session runs on macOS, in baud's macOS window; --verify and --sound run here"
    );
    std::process::ExitCode::from(2)
}
