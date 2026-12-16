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
//! `--check <file>` reads an ELF file with `readelf` and fails, naming the
//! field, unless its interpreter is the architecture's standard one, it has
//! no RPATH or RUNPATH, it needs only glibc's own libraries and libgcc_s,
//! and no glibc version newer than [`FLOOR`] ([`judge`]). `--arch` packs
//! only a binary that passes it.
//!
//! The tree is `bin/baud` and [`INSTALLED`], the files `flake.nix`
//! installs, under `baud-<version>-<arch>-linux/` in `target/package/`.
//! The tarball is written beside it, and its SHA-256 beside that, in a
//! file named for it with `.sha256` added, as `sha256sum` writes one. Each
//! entry is owned by 0, dated at the commit's time, and written in name
//! order, with modes `u=rwX,go=rX`.

use std::cmp::Ordering;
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

impl<'a> Glibc<'a> {
    /// The version a symbol version names, `GLIBC_` then dotted decimal
    /// parts; `None` for any other name, `GLIBC_PRIVATE` among them.
    pub fn parse(name: &'a str) -> Option<Glibc<'a>> {
        let v = name.strip_prefix("GLIBC_")?;
        let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        v.split('.').all(digits).then_some(Glibc(v))
    }
}

/// One dotted part as a number: no leading zeros, then the longer is the
/// larger, then the digits decide.
fn part_order(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

impl Ord for Glibc<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let (mut a, mut b) = (self.0.split('.'), other.0.split('.'));
        loop {
            match (a.next(), b.next()) {
                (None, None) => return Ordering::Equal,
                (x, y) => match part_order(x.unwrap_or("0"), y.unwrap_or("0")) {
                    Ordering::Equal => {}
                    o => return o,
                },
            }
        }
    }
}

impl PartialOrd for Glibc<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Glibc<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Glibc<'_> {}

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

/// **What the check reads of an ELF file**, borrowed from `readelf -W -h -l
/// -d -V`'s text: the machine, the interpreter, the run paths, the
/// libraries it needs and the glibc versions its symbols need.
#[derive(Debug, Default)]
pub struct Elf<'a> {
    machine: Option<&'a str>,
    interpreter: Option<&'a str>,
    run_paths: Vec<&'a str>,
    needed: Vec<&'a str>,
    versions: Vec<&'a str>,
}

/// The text between `open` and the next `close` in `line`.
fn between<'a>(line: &'a str, open: &str, close: char) -> Option<&'a str> {
    let rest = &line[line.find(open)? + open.len()..];
    Some(&rest[..rest.find(close)?])
}

impl<'a> Elf<'a> {
    /// What `text`, readelf's output, says.
    pub fn read(text: &'a str) -> Elf<'a> {
        let mut e = Elf::default();
        for line in text.lines() {
            if let Some(m) = line.trim_start().strip_prefix("Machine:") {
                e.machine = Some(m.trim());
            } else if let Some(i) = between(line, "[Requesting program interpreter: ", ']') {
                e.interpreter = Some(i);
            } else if line.contains("(RPATH)") || line.contains("(RUNPATH)") {
                e.run_paths.extend(between(line, "path: [", ']'));
            } else if line.contains("(NEEDED)") {
                e.needed.extend(between(line, "Shared library: [", ']'));
            } else if let Some(v) = between(line, "Name: ", ' ') {
                e.versions.push(v);
            }
        }
        e
    }
}

/// What the check judges, in the order it prints them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    /// The machine, which names the architecture the rest is judged for.
    Machine,
    /// The program interpreter: the standard one of the architecture.
    Interpreter,
    /// No RPATH or RUNPATH.
    RunPath,
    /// Only glibc's own libraries, and libgcc_s.
    Needed,
    /// No glibc version newer than [`FLOOR`].
    Glibc,
}

impl Field {
    /// Every field, in order.
    pub const ALL: [Field; 5] = [
        Field::Machine,
        Field::Interpreter,
        Field::RunPath,
        Field::Needed,
        Field::Glibc,
    ];

    fn word(self) -> &'static str {
        match self {
            Field::Machine => "machine",
            Field::Interpreter => "interpreter",
            Field::RunPath => "run path",
            Field::Needed => "needed",
            Field::Glibc => "glibc",
        }
    }
}

/// Whether a field passed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Judged {
    /// It holds.
    Ok,
    /// It does not.
    Failed,
}

/// **One field judged**, and what was read for it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Verdict {
    /// The field.
    pub field: Field,
    /// Its result.
    pub judged: Judged,
    /// What was read, as the line prints it.
    pub read: String,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let word = match self.judged {
            Judged::Ok => "ok",
            Judged::Failed => "FAILED",
        };
        write!(f, "{word} {}: {}", self.field.word(), self.read)
    }
}

/// glibc's own libraries, which every glibc host has, and libgcc_s, which
/// every host with glibc's unwinding has; with the interpreter beside them.
const GLIBC_LIBRARIES: [&str; 7] = [
    "libc.so.6",
    "libm.so.6",
    "libdl.so.2",
    "libpthread.so.0",
    "librt.so.1",
    "libutil.so.1",
    "libgcc_s.so.1",
];

impl Arch {
    /// The architecture readelf's `Machine:` names.
    fn of_machine(machine: &str) -> Option<Arch> {
        match machine {
            "Advanced Micro Devices X86-64" => Some(Arch::X86_64),
            "AArch64" => Some(Arch::Aarch64),
            _ => None,
        }
    }

    /// The standard program interpreter, which every glibc host of the
    /// architecture has at this path.
    pub fn interpreter(self) -> &'static str {
        match self {
            Arch::X86_64 => "/lib64/ld-linux-x86-64.so.2",
            Arch::Aarch64 => "/lib/ld-linux-aarch64.so.1",
        }
    }
}

/// **Each field of `elf` judged**, in [`Field::ALL`]'s order. A file whose
/// machine is not one a package is made for fails that field, and the
/// interpreter and the libraries are then judged against no architecture's,
/// so they fail too.
pub fn judge(elf: &Elf<'_>) -> Vec<Verdict> {
    let arch = elf.machine.and_then(Arch::of_machine);
    let verdict = |field, ok: bool, read: String| Verdict {
        field,
        judged: if ok { Judged::Ok } else { Judged::Failed },
        read,
    };
    let interpreter = arch.map(Arch::interpreter);
    let interpreter_name = interpreter.and_then(|i| i.rsplit('/').next());
    let foreign: Vec<&str> = elf
        .needed
        .iter()
        .copied()
        .filter(|n| !GLIBC_LIBRARIES.contains(n) && Some(*n) != interpreter_name)
        .collect();
    let glibc: Vec<(&str, Option<Glibc<'_>>)> = elf
        .versions
        .iter()
        .copied()
        .filter(|v| v.starts_with("GLIBC_"))
        .map(|v| (v, Glibc::parse(v)))
        .collect();
    let unreadable: Vec<&str> = glibc
        .iter()
        .filter(|(_, g)| g.is_none())
        .map(|(v, _)| *v)
        .collect();
    let newest = glibc.iter().filter_map(|(_, g)| *g).max();
    vec![
        verdict(
            Field::Machine,
            arch.is_some(),
            elf.machine.unwrap_or("none").to_string(),
        ),
        verdict(
            Field::Interpreter,
            elf.interpreter.is_some() && elf.interpreter == interpreter,
            elf.interpreter.unwrap_or("none").to_string(),
        ),
        verdict(
            Field::RunPath,
            elf.run_paths.is_empty(),
            if elf.run_paths.is_empty() {
                "none".to_string()
            } else {
                elf.run_paths.join(", ")
            },
        ),
        verdict(
            Field::Needed,
            foreign.is_empty(),
            if foreign.is_empty() {
                elf.needed.join(", ")
            } else {
                format!("not glibc's: {}", foreign.join(", "))
            },
        ),
        verdict(
            Field::Glibc,
            unreadable.is_empty() && newest.is_some_and(|n| n <= FLOOR),
            match (newest, unreadable.is_empty()) {
                (_, false) => format!("not a version: {}", unreadable.join(", ")),
                (Some(n), true) => format!("{n} at most, the floor {FLOOR}"),
                (None, true) => "no glibc version read".to_string(),
            },
        ),
    ]
}

/// **`file` checked**: readelf's text judged, each field printed on a line
/// of its own.
pub fn check(file: &Path, out: &mut impl Write) -> Result<Outcome, String> {
    let ran = Command::new("readelf")
        .args(["-W", "-h", "-l", "-d", "-V"])
        .arg(file)
        .output()
        .map_err(|e| format!("readelf: {e}"))?;
    if !ran.status.success() {
        return Err(format!(
            "readelf {}: {}",
            file.display(),
            String::from_utf8_lossy(&ran.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&ran.stdout);
    let verdicts = judge(&Elf::read(&text));
    writeln!(out, "check {}", file.display()).map_err(|e| e.to_string())?;
    for v in &verdicts {
        writeln!(out, "  {v}").map_err(|e| e.to_string())?;
    }
    Ok(if verdicts.iter().all(|v| v.judged == Judged::Ok) {
        Outcome::Passed
    } else {
        Outcome::Failed
    })
}

/// `cargo xtask package-linux --arch <x86_64|aarch64>`, run from `root`, or
/// `--check <file>`. A package is made only from a binary that passes the
/// check.
pub fn run(root: &Path, args: &[&str], out: &mut impl Write) -> Result<Outcome, String> {
    let arch = match args {
        ["--arch", word] => {
            Arch::parse(word).ok_or_else(|| format!("not an architecture: {word}"))?
        }
        ["--check", file] => return check(Path::new(file), out),
        _ => {
            return Err(
                "usage: cargo xtask package-linux --arch <x86_64|aarch64> | --check <file>"
                    .to_string(),
            );
        }
    };
    let binary = build(root, arch)?;
    if check(&binary, out)? == Outcome::Failed {
        return Ok(Outcome::Failed);
    }
    let name = format!("baud-{}-{}-linux", version(root)?, arch.word());
    let dir = target_dir(root).join("package");
    assemble(root, &binary, &dir.join(&name)).map_err(|e| e.to_string())?;
    let tar = tarball(&dir, &name, &commit_time(root)?)?;
    writeln!(out, "ok: {}", tar.display()).map_err(|e| e.to_string())?;
    Ok(Outcome::Passed)
}
