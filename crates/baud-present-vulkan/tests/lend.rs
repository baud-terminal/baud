//! **The cell path's lent memory, on each arm**: what the CPU writes
//! through the slice is what the stage reads once a frame has settled it.
//! In place that is every write; under staging it is the ranges owed and
//! no others, and the bytes copied are those ranges' and no more. Run on
//! each arm on lavapipe and on RADV.
//!
//! **Cell memory that fails part way leaves nothing made**: each step of
//! [`CellMemory::new`] forced to fail in turn, on each arm, and every
//! device object made before it destroyed when it returns; the same of the
//! sheets, of a presenter, of the pipelines and one built, of a frame
//! drawn on the instance path -- whole, framed by its chrome, and an
//! effect drawn over one -- and of a frame read back.
//!
//! **A 4K screen's copies are lent on the machine's committed arm**: the arm
//! is a fact about the machine -- its GPU, and the firmware that sets how
//! much of the GPU's memory the CPU sees -- so it is committed per GPU and
//! memory class in `tests/machines/<vendor>-<device>-<class>.txt`, keyed by
//! the GPU's PCI vendor and device ids and the class [`memory_class`] names,
//! and a presenter's arm at 4K is held to it on RADV.

#![cfg(target_os = "linux")]

mod common;
mod scenes;

use ash::vk;
use baud_core::{Owned, Term};
use baud_domain::WinSize;
use baud_font::Face;
use baud_present_vulkan::cells::{CellMemory, CellSizes, MapSide};
use baud_present_vulkan::chrome::Chrome;
use baud_present_vulkan::draw::{Framing, Pass, Records, Scene, Texel, Texels};
use baud_present_vulkan::frame::{Failed, Gpu, Premultiplied};
use baud_present_vulkan::hooks::{Calls, Live};
use baud_present_vulkan::lend::{Arm, Elems, SliceMemory, Uploaded};
use baud_present_vulkan::pipeline::{Blend, Fragment, Fx, Pipelines};
use baud_present_vulkan::present::Presenter;
use baud_present_vulkan::vk::Has;
use baud_present_wayland::Px;
use baud_render::screens::SETS;
use baud_render::{Stack, Theme};
use std::path::{Path, PathBuf};

/// Rows of eight words.
const COLS: usize = 8;
const ROWS: usize = 6;

/// A word naming `tag` and its index.
fn cell(tag: u32, i: usize) -> u32 {
    tag << 24 | u32::try_from(i).expect("a small index")
}

fn bytes_of(cells: &[u32]) -> Vec<u8> {
    cells.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn owes_what_it_was_told(gpu: &Gpu, arm: Arm) {
    let mut lent = gpu
        .lend::<u32>(
            arm,
            Elems(COLS * ROWS),
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )
        .expect("lent memory");
    assert_eq!(lent.arm(), arm);
    for (i, c) in lent.slice().iter_mut().enumerate() {
        *c = cell(0xA0, i);
    }
    lent.owe(0..COLS * ROWS);
    gpu.settle(&mut lent).expect("settled");
    assert_eq!(
        gpu.read_back(&lent).expect("read back"),
        bytes_of(lent.slice()),
        "{arm:?}: every cell written and owed is read"
    );
    let first = lent.uploaded();

    // Every cell written again; rows 2 and 3 owed, as two runs that merge.
    let before = bytes_of(lent.slice());
    for (i, c) in lent.slice().iter_mut().enumerate() {
        *c = cell(0xB0, i);
    }
    lent.owe(2 * COLS..3 * COLS);
    lent.owe(3 * COLS..4 * COLS);
    gpu.settle(&mut lent).expect("settled");
    let got = gpu.read_back(&lent).expect("read back");
    let size = size_of::<u32>();
    let (owed_from, owed_to) = (2 * COLS * size, 4 * COLS * size);
    match arm {
        Arm::InPlace => {
            assert_eq!(
                got,
                bytes_of(lent.slice()),
                "in place the stage reads every write"
            );
            assert_eq!(lent.uploaded(), Uploaded(0), "and nothing is copied");
        }
        Arm::Staging => {
            let mut want = before;
            want[owed_from..owed_to].copy_from_slice(&bytes_of(lent.slice())[owed_from..owed_to]);
            assert_eq!(got, want, "under staging the owed rows and no others");
            assert_eq!(
                first,
                Uploaded(u64::try_from(COLS * ROWS * size).expect("bytes"))
            );
            assert_eq!(
                lent.uploaded().0 - first.0,
                u64::try_from(owed_to - owed_from).expect("bytes"),
                "the owed bytes copied, no more"
            );
        }
    }
    // Through a mirror the mapping takes the owed bytes and no more, stored
    // from the mirror; a mapping the CPU writes itself is stored nothing.
    match lent.slice_memory(gpu) {
        SliceMemory::Mirror => assert_eq!(lent.stored(), lent.uploaded(), "{arm:?}: stored"),
        _ => assert_eq!(lent.stored(), Uploaded(0), "{arm:?}: stored"),
    }
    gpu.settle(&mut lent).expect("settled");
    assert_eq!(
        gpu.read_back(&lent).expect("read back"),
        got,
        "a frame that owes nothing copies nothing"
    );
    lent.destroy(gpu);
}

#[test]
fn lent_memory_is_read_as_owed_on_lavapipe() {
    let gpu = common::lavapipe();
    for arm in [Arm::InPlace, Arm::Staging] {
        owes_what_it_was_told(&gpu, arm);
    }
}

/// **On a host with no cached memory the CPU writes a cached mirror**, and
/// the stage reads the owed ranges of it and no others: lavapipe taken to
/// offer no host-cached memory, so staging's host memory is uncached.
#[test]
fn lent_memory_is_read_as_owed_through_a_mirror_on_lavapipe() {
    let gpu = common::lavapipe();
    gpu.force_uncached_host();
    let lent = gpu
        .lend::<u32>(Arm::Staging, Elems(4), vk::BufferUsageFlags::STORAGE_BUFFER)
        .expect("lent memory");
    assert_eq!(
        lent.slice_memory(&gpu),
        SliceMemory::Mirror,
        "the slice is the mirror"
    );
    lent.destroy(&gpu);
    owes_what_it_was_told(&gpu, Arm::Staging);
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn lent_memory_is_read_as_owed_on_radv() {
    let gpu = common::radv();
    let arm = gpu.arm(64 << 20);
    eprintln!("radv: {arm:?} for 64 MiB");
    owes_what_it_was_told(&gpu, Arm::Staging);
    if arm == Arm::InPlace {
        owes_what_it_was_told(&gpu, Arm::InPlace);
    }
}

#[test]
fn lavapipe_lends_in_place() {
    assert_eq!(common::lavapipe().arm(64 << 20), Arm::InPlace);
}

/// **The fallible device calls `CellMemory::new` makes on `arm`**: the
/// descriptor pool and the atlas's set; each glyph map lent; each set's
/// five buffers lent, its descriptor sets and its three mapped buffers;
/// the recorder; and the sync semaphore and the two query pools where the
/// device has them. A mapped buffer is three: its memory, its binding and
/// its mapping. A buffer lent is one mapped buffer in place, and under
/// staging a device buffer, its memory and binding, then a mapped one.
fn steps(gpu: &Gpu, arm: Arm) -> u32 {
    let lent = match arm {
        Arm::InPlace => BUFFER_STEPS,
        Arm::Staging => 2 + BUFFER_STEPS,
    };
    let has = |h: Has| u32::from(h == Has::Yes);
    let sets = u32::try_from(SETS).expect("a few sets");
    2 + 2 * lent
        + sets * (5 * lent + 1 + 3 * BUFFER_STEPS)
        + 1
        + has(gpu.sync_fd)
        + has(gpu.clock.stamps)
        + has(gpu.clock.statistics)
}

/// **Each step of `CellMemory::new` on `arm` forced to fail in turn**, and
/// after each the device objects alive what they were before it: the
/// failure is returned, and nothing it made is left. The controls: the
/// step after the last makes the memory whole, which holds objects and
/// gives them all back when destroyed, and the steps failed are every
/// fallible call the memory is made through. Named break: a step's early
/// return that drops what the steps before it made.
fn fails_whole(gpu: &Gpu, arm: Arm) {
    const WS: WinSize = WinSize {
        ws_col: 24,
        ws_row: 6,
    };
    let mut owned = Owned::new(&WS);
    let t = Term::new(owned.storage(), &WS);
    let (cols, rows) = t.geometry();
    let sizes = CellSizes {
        cols,
        rows,
        stride: t.stride(),
        styles: Elems(t.styles().one().len()),
    };
    let pipes = Pipelines::new(gpu).expect("the pipelines");
    let before = gpu.objects_live();
    let mut failed = 0;
    loop {
        gpu.fail_at(Calls(failed), Failed::OUT_OF_DEVICE_MEMORY);
        match CellMemory::new(gpu, &pipes, arm, sizes) {
            Err(e) => {
                assert_eq!(e, Failed::OUT_OF_DEVICE_MEMORY, "{arm:?}: step {failed}");
                assert_eq!(
                    gpu.objects_live(),
                    before,
                    "{arm:?}: objects left by a failure at step {failed}"
                );
                failed += 1;
            }
            Ok(mem) => {
                gpu.fail_none();
                assert!(
                    gpu.objects_live().0 > before.0,
                    "the control: a whole memory holds objects"
                );
                mem.destroy(gpu);
                assert_eq!(gpu.objects_live(), before, "{arm:?}: destroyed whole");
                break;
            }
        }
        assert!(failed <= 1000, "{arm:?}: a step past every call");
    }
    assert_eq!(failed, steps(gpu, arm), "{arm:?}: every step failed once");
    assert_eq!(
        before,
        Live(PIPELINES_HOLD),
        "the control: the pipelines' objects alone made before"
    );
    pipes.destroy();
    assert_eq!(gpu.objects_live(), Live(0), "the pipelines given back");
}

/// The objects pipelines hold before any is built: the four set layouts,
/// the two pipeline layouts, the render pass and the cache.
const PIPELINES_HOLD: usize = 8;

#[test]
fn cell_memory_that_fails_part_way_leaves_nothing_on_lavapipe() {
    let gpu = common::lavapipe();
    for arm in [Arm::InPlace, Arm::Staging] {
        fails_whole(&gpu, arm);
    }
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn cell_memory_that_fails_part_way_leaves_nothing_on_radv() {
    let gpu = common::radv();
    fails_whole(&gpu, Arm::Staging);
    if gpu.arm(64 << 20) == Arm::InPlace {
        fails_whole(&gpu, Arm::InPlace);
    }
}

/// **`make` forced to fail at each of its fallible device calls in turn**,
/// and after each the device objects alive what they were before it: the
/// failure is returned, and nothing it made is left. The step after the
/// last makes it whole, and `unmake` gives back what it holds. The steps
/// failed.
fn each_step_fails<T>(
    gpu: &Gpu,
    what: &str,
    mut make: impl FnMut() -> Result<T, Failed>,
    unmake: impl FnOnce(T),
) -> u32 {
    let before = gpu.objects_live();
    let mut failed = 0;
    loop {
        gpu.fail_at(Calls(failed), Failed::OUT_OF_DEVICE_MEMORY);
        match make() {
            Err(e) => {
                assert_eq!(e, Failed::OUT_OF_DEVICE_MEMORY, "{what}: step {failed}");
                assert_eq!(
                    gpu.objects_live(),
                    before,
                    "{what}: objects left by a failure at step {failed}"
                );
                failed += 1;
            }
            Ok(made) => {
                gpu.fail_none();
                unmake(made);
                assert_eq!(gpu.objects_live(), before, "{what}: given back whole");
                return failed;
            }
        }
        assert!(failed <= 1000, "{what}: a step past every call");
    }
}

/// The fallible device calls a host-visible buffer is made through: its
/// memory, the binding and the mapping.
const BUFFER_STEPS: u32 = 3;

/// The fallible device calls an image is made through: its memory, the
/// binding and the view.
const IMAGE_STEPS: u32 = 3;

/// The fallible device calls the sheets are made through: the sampler, the
/// two images, the curves' buffer and the two transparent texels' staging
/// buffers.
const SHEETS_STEPS: u32 = 1 + 2 * IMAGE_STEPS + 3 * BUFFER_STEPS;

/// **The sheets that fail part way leave nothing made**: the sampler, each
/// of the two images, the curves' buffer and the two transparent texels'
/// staging buffers forced to fail at each step, and every object made
/// before it destroyed. The controls: whole sheets hold objects, and the
/// steps failed are the sheets' every one. Named break: the sampler or the
/// first image left alive when a later step fails, a buffer whose memory,
/// binding or mapping fails left alive, or sheets dropped without being
/// destroyed.
fn sheets_fail_whole(gpu: &Gpu) {
    assert_eq!(
        gpu.objects_live(),
        Live(0),
        "the control: nothing made before"
    );
    let failed = each_step_fails(
        gpu,
        "sheets",
        || gpu.sheets(&baud_domain::contrast::CURVES[..]),
        |s| {
            assert!(gpu.objects_live().0 > 0, "the control: sheets hold objects");
            s.destroy(gpu);
        },
    );
    assert_eq!(failed, SHEETS_STEPS, "every step failed once");
}

/// **A presenter that fails part way leaves nothing made**: each step of
/// its cell memory and of its sheets forced to fail in turn, and every
/// device object made before it destroyed. The controls: a whole presenter
/// holds objects, and the steps failed are the cell memory's on its arm and
/// the sheets'. Named break: the cell memory left alive when the sheets
/// fail, or the pipelines when anything after them does.
fn presenter_fails_whole(gpu: &Gpu) {
    const WS: WinSize = WinSize {
        ws_col: 24,
        ws_row: 6,
    };
    let mut owned = Owned::new(&WS);
    let t = Term::new(owned.storage(), &WS);
    let (_, rows) = t.geometry();
    let need = t.stride().index()
        * (rows.index() + 1)
        * core::mem::size_of::<baud_core::PackedCell>()
        * SETS;
    let arm = gpu.arm(u64::try_from(need).expect("a size"));
    assert_eq!(
        gpu.objects_live(),
        Live(0),
        "the control: nothing made before"
    );
    let failed = each_step_fails(
        gpu,
        "presenter",
        || Presenter::new(gpu, &t),
        |p| {
            assert!(
                gpu.objects_live().0 > 0,
                "the control: a presenter holds objects"
            );
            p.destroy(gpu);
        },
    );
    assert_eq!(
        failed,
        PIPELINES_STEPS + steps(gpu, arm) + SHEETS_STEPS,
        "{arm:?}: every step failed once"
    );
}

/// The fallible device calls pipelines are made through: the four set
/// layouts, the two pipeline layouts, the render pass and the cache.
const PIPELINES_STEPS: u32 = 8;

/// The fallible device calls a pipeline is built through: its two shader
/// modules and the pipeline.
const BUILD_STEPS: u32 = 3;

/// **Pipelines that fail part way leave nothing made**: each of their set
/// layouts, pipeline layouts, render pass and cache, then each of one
/// pipeline's shader modules and the pipeline, forced to fail in turn, and
/// every object made before it destroyed. The controls: pipelines with one
/// built hold the pipelines' objects and the pipeline, and the steps failed
/// are those every one. Named break: a set layout, layout or the pass left
/// alive when a later one fails, or the vertex stage's module when the
/// fragment stage's fails.
fn pipelines_fail_whole(gpu: &Gpu) {
    assert_eq!(
        gpu.objects_live(),
        Live(0),
        "the control: nothing made before"
    );
    let failed = each_step_fails(
        gpu,
        "pipelines",
        || {
            let mut pipes = Pipelines::new(gpu)?;
            match pipes.get(Fragment::Glyph, Blend::Normal) {
                Ok(_) => Ok(pipes),
                Err(e) => {
                    assert_eq!(
                        gpu.objects_live(),
                        Live(PIPELINES_HOLD),
                        "pipelines: a failed build leaves no module"
                    );
                    pipes.destroy();
                    Err(e)
                }
            }
        },
        |pipes| {
            assert_eq!(
                gpu.objects_live(),
                Live(PIPELINES_HOLD + 1),
                "the control: the pipelines' objects and the one built"
            );
            pipes.destroy();
        },
    );
    assert_eq!(
        failed,
        PIPELINES_STEPS + BUILD_STEPS,
        "every step failed once"
    );
}

#[test]
fn pipelines_that_fail_part_way_leave_nothing_on_lavapipe() {
    pipelines_fail_whole(&common::lavapipe());
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn pipelines_that_fail_part_way_leave_nothing_on_radv() {
    pipelines_fail_whole(&common::radv());
}

/// The fallible device calls a command buffer submitted alone and waited
/// for is made through: its beginning, its end, its fence and the
/// submission.
const SUBMIT_STEPS: u32 = 4;

/// The fallible device calls a texture is uploaded through: its image's,
/// its staging buffer's and the copy's command buffer.
const TEXTURE_STEPS: u32 = IMAGE_STEPS + BUFFER_STEPS + SUBMIT_STEPS;

/// **The frames drawn on the instance path a fault is forced in**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    /// A whole frame without framing or an effect.
    Whole,
    /// A whole frame framed by its chrome, each of the three strips with a
    /// record of its own.
    Framed,
    /// An effect by one pass drawn over a frame.
    Effect,
}

impl Frame {
    /// Its name in a failure's message.
    fn name(self) -> &'static str {
        match self {
            Frame::Whole => "draw",
            Frame::Framed => "framed draw",
            Frame::Effect => "effect draw",
        }
    }

    /// **The fallible device calls it is drawn through**, its pipelines
    /// built: its buffers', the backgrounds' texture's, the descriptor
    /// pool's, its sets', the target's view's, the framebuffer's and the
    /// command buffer's submitted. Its buffers are the grid's `U` and the
    /// records', and a framed frame's three strips' `U`s besides, and an
    /// effect's uniform.
    fn steps(self) -> u32 {
        let buffers = match self {
            Frame::Whole => 2,
            Frame::Framed => 2 + 3,
            Frame::Effect => 2 + 1,
        };
        buffers * BUFFER_STEPS + TEXTURE_STEPS + 4 + SUBMIT_STEPS
    }
}

/// **A frame that fails part way leaves nothing made**: each step of
/// `frame` on the instance path forced to fail in turn, and every device
/// object made before it destroyed. The controls: the frame drawn whole
/// after them, over the target cleared as before, is the frame drawn
/// before them pixel for pixel and leaves the objects as they were, and
/// the steps failed are the frame's every one. Named break: a buffer --
/// a strip's `U` or an effect's uniform among them -- the backgrounds'
/// texture, the pool or the view left alive when a later step fails, or
/// the texture's image when its staging buffer fails.
fn draw_fails_whole(gpu: &Gpu, frame: Frame) {
    let mut pipes = Pipelines::new(gpu).expect("the pipelines");
    let data = scenes::jetbrains_mono();
    let faces = [Face::parse(&data).expect("JetBrains Mono")];
    let renderer = scenes::renderer(
        Stack::new(&faces).expect("a stack"),
        Theme::dark(),
        WinSize {
            ws_col: 4,
            ws_row: 2,
        },
    );
    let (w, h) = match frame {
        Frame::Framed => {
            let (w, h) = renderer.whole_size();
            (Px(w.value()), Px(h.value()))
        }
        Frame::Whole | Frame::Effect => (Px(16), Px(8)),
    };
    let t = gpu.target(w, h).expect("a target");
    let bg: Vec<u8> = (0..8u32)
        .flat_map(|i| (0xff00_0000 | (i * 0x0010_2030)).to_le_bytes())
        .collect();
    let mask = [0x80u8; 64];
    let curves: Vec<u8> = (0..=255u8).collect();
    let sheets = common::sheets(
        gpu,
        Texels {
            width: Px(8),
            height: Px(8),
            texel: Texel::Coverage,
            bytes: &mask,
        },
        Texels {
            width: Px(1),
            height: Px(1),
            texel: Texel::Argb,
            bytes: &[0u8; 4],
        },
        &curves,
    );
    let records = common::record((4, 2), (8, 8), (0, 0), (0xfff0_e010, 0));
    let strips = [
        common::record((0, 0), (4, 4), (0, 0), (0xff20_40e0, 0)),
        common::record((1, 0), (4, 4), (0, 0), (0xff40_e020, 0)),
        common::record((0, 1), (4, 4), (0, 0), (0xffe0_2040, 0)),
    ];
    let scene = Scene {
        u: [
            w.0 as f32, h.0 as f32, 4.0, 4.0, 4.0, 2.0, 8.0, 8.0, 1.0, 1.0, 0.0, 0.0,
        ],
        backgrounds: Texels {
            width: Px(4),
            height: Px(2),
            texel: Texel::Argb,
            bytes: &bg,
        },
        sheets: &sheets,
        records: &records,
        count: Records(1),
        framing: (frame == Frame::Framed).then(|| Framing {
            chrome: Chrome::of(&renderer, (w, h)),
            strips: [&strips[0], &strips[1], &strips[2]],
        }),
    };
    let effect_u = [0x40u8; 144];
    let draw = |pipes: &mut Pipelines| match frame {
        Frame::Whole | Frame::Framed => gpu.draw(pipes, &t, &scene, Pass::Whole),
        Frame::Effect => gpu.draw_effect(pipes, &t, &scene, Fx::Fire, Blend::Normal, &effect_u),
    };
    let page = Premultiplied::from_parts(
        baud_domain::Chan::from_u8(u32::to_be_bytes(0xff10_2030)[1]),
        baud_domain::Chan::from_u8(u32::to_be_bytes(0xff10_2030)[2]),
        baud_domain::Chan::from_u8(u32::to_be_bytes(0xff10_2030)[3]),
        baud_domain::Chan::from_u8(u32::to_be_bytes(0xff10_2030)[0]),
    )
    .expect("a premultiplied word");
    gpu.clear(&t, page, None).expect("the target cleared");
    draw(&mut pipes).expect("the frame before");
    let want = gpu.read(&t).expect("the frame before, read back");
    gpu.clear(&t, page, None).expect("the target cleared again");
    let failed = each_step_fails(gpu, frame.name(), || draw(&mut pipes), |()| ());
    assert_eq!(failed, frame.steps(), "every step failed once");
    assert_eq!(
        gpu.read(&t).expect("the frame after, read back"),
        want,
        "the control: the frame drawn whole is the frame before"
    );
    sheets.destroy(gpu);
    pipes.destroy();
    gpu.drop_target(t);
    assert_eq!(gpu.objects_live(), Live(0), "everything given back");
}

#[test]
fn a_frame_that_fails_part_way_leaves_nothing_on_lavapipe() {
    draw_fails_whole(&common::lavapipe(), Frame::Whole);
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn a_frame_that_fails_part_way_leaves_nothing_on_radv() {
    draw_fails_whole(&common::radv(), Frame::Whole);
}

#[test]
fn a_framed_frame_that_fails_part_way_leaves_nothing_on_lavapipe() {
    draw_fails_whole(&common::lavapipe(), Frame::Framed);
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn a_framed_frame_that_fails_part_way_leaves_nothing_on_radv() {
    draw_fails_whole(&common::radv(), Frame::Framed);
}

#[test]
fn an_effect_that_fails_part_way_leaves_nothing_on_lavapipe() {
    draw_fails_whole(&common::lavapipe(), Frame::Effect);
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn an_effect_that_fails_part_way_leaves_nothing_on_radv() {
    draw_fails_whole(&common::radv(), Frame::Effect);
}

/// **A read that fails part way leaves nothing made**: its buffer's
/// memory, binding and mapping, then its command buffer's beginning, end,
/// fence and submission, forced to fail in turn, and the buffer and the
/// command buffer destroyed after each. The controls: the read whole is
/// every pixel, and the steps failed are a buffer's and a submission's.
/// Named break: the buffer left alive when its memory or binding fails, or
/// the command buffer when its beginning, end or fence fails.
fn read_fails_whole(gpu: &Gpu) {
    let t = gpu.target(Px(8), Px(4)).expect("a target");
    assert_eq!(
        gpu.objects_live(),
        Live(0),
        "the control: nothing made before"
    );
    let failed = each_step_fails(
        gpu,
        "read",
        || gpu.read(&t),
        |words| assert_eq!(words.len(), 8 * 4, "the control: every pixel"),
    );
    assert_eq!(
        failed,
        BUFFER_STEPS + SUBMIT_STEPS,
        "every step failed once"
    );
    gpu.drop_target(t);
}

#[test]
fn sheets_that_fail_part_way_leave_nothing_on_lavapipe() {
    sheets_fail_whole(&common::lavapipe());
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn sheets_that_fail_part_way_leave_nothing_on_radv() {
    sheets_fail_whole(&common::radv());
}

#[test]
fn a_presenter_that_fails_part_way_leaves_nothing_on_lavapipe() {
    presenter_fails_whole(&common::lavapipe());
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn a_presenter_that_fails_part_way_leaves_nothing_on_radv() {
    presenter_fails_whole(&common::radv());
}

#[test]
fn a_read_that_fails_part_way_leaves_nothing_on_lavapipe() {
    read_fails_whole(&common::lavapipe());
}

#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn a_read_that_fails_part_way_leaves_nothing_on_radv() {
    read_fails_whole(&common::radv());
}

/// The largest 4K shape: 3840x2160 at an eight by sixteen cell, less a
/// margin.
const FOUR_K: WinSize = WinSize {
    ws_col: 478,
    ws_row: 135,
};

fn arm_word(arm: Arm) -> &'static str {
    match arm {
        Arm::InPlace => "in place",
        Arm::Staging => "staging",
    }
}

/// **The arm a machine's file commits**: its one line, `arm: in place` or
/// `arm: staging`; anything else is no arm.
fn committed(text: &str) -> Option<Arm> {
    match text.lines().collect::<Vec<_>>()[..] {
        ["arm: in place"] => Some(Arm::InPlace),
        ["arm: staging"] => Some(Arm::Staging),
        _ => None,
    }
}

/// **Whether `live`, the arm `device` took, is the arm committed at
/// `path`**, whose text is `text` where the file exists. A machine with no
/// file, or a file that is not one arm line, fails naming the file to
/// commit; a different arm fails naming both.
fn judged(path: &Path, text: Option<&str>, device: &str, live: Arm) -> Result<(), String> {
    let add = format!(
        "commit {} holding one line, `arm: in place` or `arm: staging`: the arm {device}'s \
         memory on this machine is to take for a 4K screen's copies, from its memory types",
        path.display()
    );
    match text.map(committed) {
        None => Err(format!(
            "no arm is committed for this GPU and memory class: {add} (it took {})",
            arm_word(live)
        )),
        Some(None) => Err(format!("{} is not one arm line: {add}", path.display())),
        Some(Some(want)) if want == live => Ok(()),
        Some(Some(want)) => Err(format!(
            "{device} took {} where {} commits {}",
            arm_word(live),
            path.display(),
            arm_word(want)
        )),
    }
}

/// MiB, in bytes.
const MIB: vk::DeviceSize = 1 << 20;

/// **How much of the GPU's own memory the CPU sees, as a word**: `unified`
/// where the GPU has no memory of its own (an integrated GPU, or the CPU
/// itself); otherwise from the largest device-local heap with a memory type
/// that is device-local and host-visible -- `bar-full` where that heap is
/// as large as the largest device-local heap (a resizable BAR: the CPU sees
/// all of it), `bar-<n>m` where it is a window of n MiB (a fixed BAR,
/// commonly 256), and `bar-none` where no such type exists. The window's
/// size is named rather than "small" so that two windows never share a
/// file. The firmware's BAR is what moves one GPU's memory types between
/// machines, and the arm depends on those types.
fn memory_class(
    kind: vk::PhysicalDeviceType,
    props: &vk::PhysicalDeviceMemoryProperties,
) -> String {
    if kind == vk::PhysicalDeviceType::INTEGRATED_GPU || kind == vk::PhysicalDeviceType::CPU {
        return "unified".to_owned();
    }
    let heaps = &props.memory_heaps[..usize::try_from(props.memory_heap_count)
        .unwrap_or(0)
        .min(props.memory_heaps.len())];
    let types = &props.memory_types[..usize::try_from(props.memory_type_count)
        .unwrap_or(0)
        .min(props.memory_types.len())];
    let local = heaps
        .iter()
        .filter(|h| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
        .map(|h| h.size)
        .max()
        .unwrap_or(0);
    let mapped = vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE;
    let seen = types
        .iter()
        .filter(|t| t.property_flags.contains(mapped))
        .filter_map(|t| heaps.get(usize::try_from(t.heap_index).ok()?))
        .map(|h| h.size)
        .max();
    match seen {
        None => "bar-none".to_owned(),
        Some(n) if n >= local => "bar-full".to_owned(),
        Some(n) => format!("bar-{}m", n / MIB),
    }
}

/// **This machine's file, and the device's name**: the GPU's PCI vendor
/// and device ids, in hex, and its [`memory_class`].
#[allow(unsafe_code)]
fn machine_file(gpu: &Gpu) -> (PathBuf, String) {
    // SAFETY: a physical device of this instance.
    let (p, mem) = unsafe {
        let i = &gpu.vulkan.instance;
        (
            i.get_physical_device_properties(gpu.physical),
            i.get_physical_device_memory_properties(gpu.physical),
        )
    };
    let name = p
        .device_name_as_c_str()
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = format!(
        "{:04x}-{:04x}-{}.txt",
        p.vendor_id,
        p.device_id,
        memory_class(p.device_type, &mem)
    );
    (
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/machines")
            .join(file),
        name,
    )
}

/// Memory of `heaps`, each `(bytes, device-local)`, and `types`, each
/// `(heap, device-local and host-visible)`.
fn memory(
    heaps: &[(vk::DeviceSize, bool)],
    types: &[(u32, bool)],
) -> vk::PhysicalDeviceMemoryProperties {
    let mut p = vk::PhysicalDeviceMemoryProperties::default();
    for (i, &(size, local)) in heaps.iter().enumerate() {
        p.memory_heaps[i] = vk::MemoryHeap {
            size,
            flags: match local {
                true => vk::MemoryHeapFlags::DEVICE_LOCAL,
                false => vk::MemoryHeapFlags::empty(),
            },
        };
    }
    for (i, &(heap, mapped)) in types.iter().enumerate() {
        p.memory_types[i] = vk::MemoryType {
            heap_index: heap,
            property_flags: match mapped {
                true => {
                    vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE
                }
                false => vk::MemoryPropertyFlags::DEVICE_LOCAL,
            },
        };
    }
    p.memory_heap_count = u32::try_from(heaps.len()).expect("heaps");
    p.memory_type_count = u32::try_from(types.len()).expect("types");
    p
}

/// **A memory class names how much of the GPU's memory the CPU sees**:
/// all of a 16 GiB heap is `bar-full`, a 256 MiB window beside it is
/// `bar-256m`, no mapped local type is `bar-none`, and an integrated GPU
/// or the CPU is `unified` whatever its heaps.
#[test]
fn a_memory_class_names_how_much_of_the_gpu_s_memory_the_cpu_sees() {
    let discrete = vk::PhysicalDeviceType::DISCRETE_GPU;
    let vram = 16 << 30;
    let host = (32 << 30, false);
    let full = memory(&[(vram, true), host], &[(0, false), (0, true)]);
    let window = memory(
        &[(vram, true), host, (256 * MIB, true)],
        &[(0, false), (2, true)],
    );
    let none = memory(&[(vram, true), host], &[(0, false)]);
    assert_eq!(memory_class(discrete, &full), "bar-full");
    assert_eq!(memory_class(discrete, &window), "bar-256m");
    assert_eq!(memory_class(discrete, &none), "bar-none");
    for kind in [
        vk::PhysicalDeviceType::INTEGRATED_GPU,
        vk::PhysicalDeviceType::CPU,
    ] {
        assert_eq!(memory_class(kind, &window), "unified");
    }
}

/// **A machine's arm passes only as its committed line**: the arm
/// committed passes; the other arm, a file that is not one arm line, and no
/// file at all each fail, the last two naming the file to commit.
#[test]
fn a_machine_s_arm_passes_only_as_its_committed_line() {
    let path = Path::new("tests/machines/1002-7550-bar-full.txt");
    let device = "a GPU";
    for (arm, other) in [(Arm::Staging, Arm::InPlace), (Arm::InPlace, Arm::Staging)] {
        let line = format!("arm: {}\n", arm_word(arm));
        assert_eq!(judged(path, Some(&line), device, arm), Ok(()), "{line}");
        let wrong = judged(path, Some(&line), device, other).expect_err("the other arm");
        assert!(wrong.contains("commits"), "{wrong}");
    }
    for text in [
        None,
        Some(""),
        Some("arm: cached\n"),
        Some("arm: staging\narm: staging\n"),
    ] {
        let e = judged(path, text, device, Arm::Staging).expect_err("no arm committed");
        assert!(
            e.contains("commit tests/machines/1002-7550-bar-full.txt"),
            "{e}"
        );
    }
}

/// **A 4K screen's copies are lent on this machine's committed arm**: a
/// presenter for [`FOUR_K`] is made, and the arm its cell memory took is
/// the one `tests/machines/` commits for this GPU and memory class. The arm is
/// read from the presenter, never from the memory properties the choice
/// reads. An RX 9070 XT under RADV stages: its device-local memory the CPU
/// sees is uncached. Another machine -- an integrated GPU on unified
/// memory, say -- adds its file when this fails there naming it, with the
/// arm its memory is to take read from the device's memory types: `arm: in
/// place` where some device-local type is host-visible, coherent and cached.
#[test]
#[ignore = "needs an AMD GPU: tools/scripts/linux-vulkan-radv.sh"]
fn a_4k_screen_s_copies_are_lent_on_the_machine_s_committed_arm_on_radv() {
    let gpu = common::radv();
    let (path, device) = machine_file(&gpu);
    let mut owned = Owned::new(&FOUR_K);
    let t = Term::new(owned.storage(), &FOUR_K);
    let p = Presenter::new(&gpu, &t).expect("a presenter at 4K");
    let live = p.arm();
    p.destroy(&gpu);
    let text = std::fs::read_to_string(&path).ok();
    eprintln!("{device}: {} at 4K, {}", arm_word(live), path.display());
    if let Err(e) = judged(&path, text.as_deref(), &device, live) {
        panic!("{e}");
    }
}

/// **The `CU` words and the band bases are written and never read**: each
/// set holds them as a lending whose mapping it reaches only as a
/// `WcSlice` (`Lent::written`) on every host, so a read of either does not
/// compile (`baud_domain::WcSlice`'s `compile_fail` cases).
#[test]
fn the_uniforms_and_bases_are_write_only() {
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cells.rs"))
        .expect("cells.rs");
    for field in ["cu", "seg_base"] {
        let decl = src
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with(&format!("{field}: ")))
            .unwrap_or_else(|| panic!("{field}: no field"));
        assert_eq!(decl, format!("{field}: Lent<u32>,"), "{field}'s holder");
        assert!(
            src.contains(&format!(".{field}.written()")),
            "{field} is written through its write-only view"
        );
        for read in ["cpu()", "lent()"] {
            assert!(
                !src.contains(&format!(".{field}.{read}")),
                "{field} is reached as .{read}, not write-only"
            );
        }
    }
}

/// **What a mirror costs in host memory**: on a host with no cached memory,
/// each set's copy, renditions and overlay and both glyph maps are held
/// twice, mapped and mirrored, and the mirrors are those slices' bytes and
/// no more. Printed at 200x51 and 400x150 for the memory column.
#[test]
fn a_mirror_holds_the_read_slices_once_more_and_no_more() {
    let gpu = common::lavapipe();
    gpu.force_uncached_host();
    let pipes = Pipelines::new(&gpu).expect("the pipelines");
    for (c, r) in [(200, 51), (400, 150)] {
        let ws = WinSize {
            ws_col: c,
            ws_row: r,
        };
        let mut owned = Owned::new(&ws);
        let t = Term::new(owned.storage(), &ws);
        let (cols, rows) = t.geometry();
        let sizes = CellSizes {
            cols,
            rows,
            stride: t.stride(),
            styles: Elems(baud_render::cell_styles_len(&t, cols, rows).0),
        };
        let mut mem = CellMemory::new(&gpu, &pipes, Arm::Staging, sizes).expect("memory");
        let mirrored = mem.mirror_bytes().0;
        let mut slices = mem.lease().expect("no frame flies").lend().0;
        let bytes = |n: usize, size: usize| u64::try_from(n * size).expect("bytes");
        let copies: u64 = slices
            .copies()
            .iter()
            .map(|s| bytes(s.len(), size_of::<baud_domain::PackedCell>()))
            .sum();
        let styles: u64 = slices
            .styles()
            .iter()
            .map(|s| bytes(s.len(), size_of::<baud_render::Resolved>()))
            .sum();
        let overlay: u64 = slices
            .overlay()
            .iter()
            .map(|s| bytes(s.len().div_ceil(4).max(1), 4))
            .sum();
        let maps: u64 = [MapSide::First, MapSide::Second]
            .into_iter()
            .filter_map(|side| slices.take_map(side))
            .map(|s| bytes(s.len(), size_of::<baud_render::MapEntry>()))
            .sum();
        eprintln!(
            "{c}x{r}: mirrors {mirrored} B (copies {copies}, renditions {styles}, overlay {overlay}, maps {maps})"
        );
        assert_eq!(
            mirrored,
            copies + styles + overlay + maps,
            "{c}x{r}: mirrored"
        );
        mem.destroy(&gpu);
    }
    pipes.destroy();
}
