//! `cargo xtask package-linux --arch <x86_64|aarch64>`: baud as a tarball
//! that runs on a Linux host's own glibc and opens the host's own Vulkan
//! loader and drivers.
//!
//! The binary is linked by zig against the symbols of glibc [`FLOOR`]
//! (`cargo zigbuild`, the target's name suffixed with the floor), so it runs
//! through the host's standard interpreter with no run path and no bundled
//! library. `libvulkan.so.1`, which the GPU arm opens at run time, is then
//! the host's loader, and the drivers it finds are the host's.
//!
//! The tree is `bin/baud` and [`INSTALLED`], the files `flake.nix`
//! installs, under `baud-<version>-<arch>-linux/` in `target/package/`.
//! The tarball is written beside it, and its SHA-256 beside that, in a
//! file named for it with `.sha256` added, as `sha256sum` writes one. Each
//! entry is owned by 0, dated at the commit's time, and written in name
//! order, with modes `u=rwX,go=rX`.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::repo::Repo;
use crate::sha256;
use crate::third_party::Outcome;

/// The machine a package is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arch {
    /// x86-64.
    X86_64,
    /// 64-bit Arm.
    Aarch64,
}

impl Arch {
    /// The architecture a command line names: `x86_64` or `aarch64`.
    pub fn parse(word: &str) -> Option<Arch> {
        match word {
            "x86_64" => Some(Arch::X86_64),
            "aarch64" => Some(Arch::Aarch64),
            _ => None,
        }
    }

    /// Its name in the package's name and on a command line.
    pub fn word(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        }
    }

    /// The Rust target the binary is built for.
    pub fn triple(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64-unknown-linux-gnu",
            Arch::Aarch64 => "aarch64-unknown-linux-gnu",
        }
    }

    /// The variable that names cargo's linker for [`Arch::triple`].
    fn linker_variable(self) -> &'static str {
        match self {
            Arch::X86_64 => "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER",
            Arch::Aarch64 => "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER",
        }
    }
}

/// **A glibc version** as a symbol version names it, `GLIBC_2.28` or
/// `GLIBC_2.2.5` read as `2.28` and `2.2.5`: its parts compared as numbers,
/// left to right, a missing part read as 0.
#[derive(Clone, Copy, Debug)]
pub struct Glibc<'a>(&'a str);

/// **The oldest glibc the package runs on: 2.28.**
pub const FLOOR: Glibc<'static> = Glibc("2.28");

impl fmt::Display for Glibc<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// One thing the package installs beside `bin/baud`: a path in the
/// repository and the path under the package's prefix it goes to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Installed {
    /// One file.
    File {
        /// In the repository.
        from: &'static str,
        /// Under the prefix.
        to: &'static str,
    },
    /// A folder and everything below it.
    Folder {
        /// In the repository.
        from: &'static str,
        /// Under the prefix.
        to: &'static str,
    },
}

const fn file(from: &'static str, to: &'static str) -> Installed {
    Installed::File { from, to }
}

/// **What the package installs beside `bin/baud`**: the licences of the
/// fonts drawn into the binary, baud's own licence and notices, the desktop
/// entry, named for the window's Wayland app_id, and its icon at each size
/// drawn. `flake.nix`'s `postInstall` installs the same, and
/// `tests/package_linux.rs` holds the two equal.
pub const INSTALLED: [Installed; 26] = [
    file(
        "crates/baud-app/fonts/built/OFL.txt",
        "share/doc/baud/fonts/built/OFL.txt",
    ),
    file(
        "crates/baud-app/fonts/built/FONTLOG.txt",
        "share/doc/baud/fonts/built/FONTLOG.txt",
    ),
    file(
        "crates/baud-app/fonts/built/AUTHORS.txt",
        "share/doc/baud/fonts/built/AUTHORS.txt",
    ),
    file(
        "crates/baud-app/fonts/built/MANIFEST",
        "share/doc/baud/fonts/built/MANIFEST",
    ),
    file(
        "crates/baud-app/fonts/glyphs/languages/hebrew/OFL.txt",
        "share/doc/baud/fonts/glyphs/languages/hebrew/OFL.txt",
    ),
    file(
        "crates/baud-app/fonts/glyphs/languages/hebrew/SOURCE",
        "share/doc/baud/fonts/glyphs/languages/hebrew/SOURCE",
    ),
    file(
        "crates/baud-app/fonts/glyphs/languages/devanagari/SOURCE",
        "share/doc/baud/fonts/glyphs/languages/devanagari/SOURCE",
    ),
    file(
        "crates/baud-app/fonts/jetbrains-mono/OFL.txt",
        "share/doc/baud/fonts/jetbrains-mono/OFL.txt",
    ),
    file(
        "crates/baud-app/fonts/jetbrains-mono/AUTHORS.txt",
        "share/doc/baud/fonts/jetbrains-mono/AUTHORS.txt",
    ),
    file(
        "crates/baud-app/fonts/jetbrains-mono/SOURCE",
        "share/doc/baud/fonts/jetbrains-mono/SOURCE",
    ),
    file(
        "crates/baud-app/fonts/symbols-nerd-font/LICENSE",
        "share/doc/baud/fonts/symbols-nerd-font/LICENSE",
    ),
    file(
        "crates/baud-app/fonts/symbols-nerd-font/README.md",
        "share/doc/baud/fonts/symbols-nerd-font/README.md",
    ),
    file(
        "crates/baud-app/fonts/symbols-nerd-font/SOURCE",
        "share/doc/baud/fonts/symbols-nerd-font/SOURCE",
    ),
    Installed::Folder {
        from: "crates/baud-app/fonts/symbols-nerd-font/icon-licences",
        to: "share/doc/baud/fonts/symbols-nerd-font/icon-licences",
    },
    file(
        "crates/baud-app/fonts/stix-two-math/OFL.txt",
        "share/doc/baud/fonts/stix-two-math/OFL.txt",
    ),
    file(
        "crates/baud-app/fonts/stix-two-math/SOURCE",
        "share/doc/baud/fonts/stix-two-math/SOURCE",
    ),
    file("LICENSE", "share/doc/baud/LICENSE"),
    file("THIRD_PARTY.md", "share/doc/baud/THIRD_PARTY.md"),
    file(
        "nix/packaging/linux/org.baud.terminal.desktop",
        "share/applications/org.baud.terminal.desktop",
    ),
    file(
        "docs/assets/logo/baud-icon-dock-16.png",
        "share/icons/hicolor/16x16/apps/org.baud.terminal.png",
    ),
    file(
        "docs/assets/logo/baud-icon-dock-32.png",
        "share/icons/hicolor/32x32/apps/org.baud.terminal.png",
    ),
    file(
        "docs/assets/logo/baud-icon-dock-64.png",
        "share/icons/hicolor/64x64/apps/org.baud.terminal.png",
    ),
    file(
        "docs/assets/logo/baud-icon-dock-128.png",
        "share/icons/hicolor/128x128/apps/org.baud.terminal.png",
    ),
    file(
        "docs/assets/logo/baud-icon-dock-256.png",
        "share/icons/hicolor/256x256/apps/org.baud.terminal.png",
    ),
    file(
        "docs/assets/logo/baud-icon-dock-512.png",
        "share/icons/hicolor/512x512/apps/org.baud.terminal.png",
    ),
    file(
        "docs/assets/logo/baud-icon-dock.svg",
        "share/icons/hicolor/scalable/apps/org.baud.terminal.svg",
    ),
];

/// **The package's tree in `dir`**: `bin/baud`, a copy of `binary`, and
/// [`INSTALLED`], copied from the repository at `root`. What `dir` held
/// before is removed first.
pub fn assemble(root: &Path, binary: &Path, dir: &Path) -> io::Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    copy(binary, &dir.join("bin/baud"))?;
    for item in INSTALLED {
        match item {
            Installed::File { from, to } => copy(&root.join(from), &dir.join(to))?,
            Installed::Folder { from, to } => copy_folder(&root.join(from), &dir.join(to))?,
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", from.display())))
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_folder(&e.path(), &target)?;
        } else {
            copy(&e.path(), &target)?;
        }
    }
    Ok(())
}

/// The workspace's version, `[workspace.package]`'s in `root`'s manifest.
pub fn version(root: &Path) -> Result<String, String> {
    let text =
        fs::read_to_string(root.join("Cargo.toml")).map_err(|e| format!("Cargo.toml: {e}"))?;
    let table: toml::Table = text.parse().map_err(|e| format!("Cargo.toml: {e}"))?;
    table
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| "Cargo.toml names no workspace.package.version".to_string())
}

/// The folder cargo builds in: `CARGO_TARGET_DIR`, from `root` when it is
/// relative, or `root`'s `target`.
fn target_dir(root: &Path) -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR") {
        Some(d) => root.join(d),
        None => root.join("target"),
    }
}

/// **The release binary for `arch`, linked by zig against [`FLOOR`]'s
/// symbols.** Two of the dev shell's variables are taken out of cargo's
/// environment:
/// - the target's linker ([`Arch::linker_variable`]), which cargo-zigbuild
///   leaves standing where it is set, so the binary would be linked by the
///   shell's linker against the shell's glibc;
/// - `NIX_LD_USE_RESPONSE_FILE`: cargo-zigbuild links the build scripts
///   with the default `cc`, whose `lld` wrapper from the toolchain fails on
///   that variable's path.
fn build(root: &Path, arch: Arch) -> Result<PathBuf, String> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let target = format!("{}.{FLOOR}", arch.triple());
    let status = Command::new(cargo)
        .args(["zigbuild", "--release", "-p", "baud", "--target", &target])
        .env_remove(arch.linker_variable())
        .env_remove("NIX_LD_USE_RESPONSE_FILE")
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo zigbuild: {e}"))?;
    if !status.success() {
        return Err(format!("cargo zigbuild --target {target}: {status}"));
    }
    Ok(target_dir(root).join(arch.triple()).join("release/baud"))
}

/// The commit's time, as seconds since the epoch, written as git writes it,
/// read through the repository's read-only handle.
fn commit_time(root: &Path) -> Result<String, String> {
    let out = Repo::from_env(root)
        .and_then(|r| r.read(&["log", "-1", "--format=%ct", "HEAD"]))
        .and_then(|mut c| c.output())
        .map_err(|e| format!("git log: {e}"))?;
    let time = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || time.is_empty() {
        return Err(format!("git log: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(time)
}

/// **The tarball of `dir`'s folder `name`**, `<name>.tar.gz` beside it,
/// each entry owned by 0 and dated `time`, in name order, and gzip's header
/// without a name or a time; then its SHA-256 in `<name>.tar.gz.sha256`.
fn tarball(dir: &Path, name: &str, time: &str) -> Result<PathBuf, String> {
    let file = format!("{name}.tar.gz");
    let status = Command::new("tar")
        .args([
            "--sort=name",
            "--owner=0",
            "--group=0",
            "--numeric-owner",
            "--mode=u=rwX,go=rX",
            "--format=gnu",
            &format!("--mtime=@{time}"),
            "--use-compress-program=gzip -n -9",
            "-cf",
            &file,
            name,
        ])
        .current_dir(dir)
        .status()
        .map_err(|e| format!("tar: {e}"))?;
    if !status.success() {
        return Err(format!("tar: {status}"));
    }
    let path = dir.join(&file);
    let sum = sha256::file(&path).map_err(|e| format!("{file}: {e}"))?;
    fs::write(
        dir.join(format!("{file}.sha256")),
        format!("{sum}  {file}\n"),
    )
    .map_err(|e| format!("{file}.sha256: {e}"))?;
    Ok(path)
}

/// `cargo xtask package-linux --arch <x86_64|aarch64>`, run from `root`.
pub fn run(root: &Path, args: &[&str], out: &mut impl Write) -> Result<Outcome, String> {
    let arch = match args {
        ["--arch", word] => {
            Arch::parse(word).ok_or_else(|| format!("not an architecture: {word}"))?
        }
        _ => {
            return Err("usage: cargo xtask package-linux --arch <x86_64|aarch64>".to_string());
        }
    };
    let binary = build(root, arch)?;
    let name = format!("baud-{}-{}-linux", version(root)?, arch.word());
    let dir = target_dir(root).join("package");
    assemble(root, &binary, &dir.join(&name)).map_err(|e| e.to_string())?;
    let tar = tarball(&dir, &name, &commit_time(root)?)?;
    writeln!(out, "ok: {}", tar.display()).map_err(|e| e.to_string())?;
    Ok(Outcome::Passed)
}
