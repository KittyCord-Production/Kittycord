use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::{ControlFlow, Range};
use std::sync::OnceLock;

use iced_x86::{
    Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, MemorySize, Mnemonic, OpAccess,
    OpKind, Register,
};

use crate::utils::arguments;
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::flow::{self, Holder, Returns, Value};
use crate::utils::image::{Callees, Image, Slots, Survivors, choose};
use crate::utils::ops::{self, Compared, Flags, Insn, Mem, Op, Operand, Reg, Target};

pub static BASICS: OnceLock<Basics> = OnceLock::new();
pub static PREPARED: OnceLock<bool> = OnceLock::new();

pub fn readiness() -> Result<(), &'static str> {
    match PREPARED.get() {
        Some(true) => Ok(()),
        Some(false) => Err("Native settings controls are unavailable on this Discord build."),
        None => Err("Loading..."),
    }
}

pub use crate::api::SharedString;

thread_local! {
    static UNZOOMED: Cell<bool> = const { Cell::new(false) };
}

pub fn zoom() -> f32 {
    if UNZOOMED.get() {
        return 1.0;
    }
    // SAFETY: the getter was matched in the host's member row and reads a thread local that defaults to 1.0.
    crate::patches::better_activities::native().map_or(1.0, |native| unsafe { native.scale() })
}

// Phoenix draws its header popout menus at the same size at every zoom.
pub fn unzoomed<T>(build: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            UNZOOMED.set(self.0);
        }
    }
    let _restore = Restore(UNZOOMED.replace(true));
    build()
}

pub struct Style {
    pub(super) ptr: *mut u8,
    pub layout: &'static Layout,
}

impl Style {
    pub fn put<T>(&self, at: usize, value: T) {
        // SAFETY: the field offsets come from the host's StyleRefinement formatter.
        unsafe { self.ptr.add(at).cast::<T>().write_unaligned(value) }
    }

    pub fn px<const N: usize>(&self, at: usize, value: f32) {
        self.put(at, [u64::from((value * zoom()).to_bits()) << 32; N]);
    }

    pub fn width(&self, width: f32) {
        self.put(self.layout.size, (u64::from(width.to_bits()) << 32) | 2);
    }

    pub fn border(&self) {
        self.border_with_color([0.65, 0.05, 0.65, 0.18]);
    }

    pub(crate) fn border_with_color(&self, color: [f32; 4]) {
        self.px::<4>(self.layout.border_widths, 1.0);
        self.put(self.layout.border_color, 1u32);
        self.put(self.layout.border_color + 4, color);
    }

    pub fn background(&self, color: [f32; 4]) {
        let at = self.layout.background;
        self.put(at, 0u64);
        self.put(at + 8, color);
        self.put(at + 0x18, [0u64; 6]);
    }

    pub fn flex_grow(&self, value: f32) {
        self.put(self.layout.flex_grow, (u64::from(value.to_bits()) << 32) | 1);
    }

    pub fn flex_shrink(&self, value: f32) {
        self.put(self.layout.flex_shrink, (u64::from(value.to_bits()) << 32) | 1);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub struct Basics {
    pub sign_in: usize,
    pub div_new: usize,
    pub location: usize,
    pub div_flex: usize,
    pub flex_col: usize,
    pub style_mut: usize,
    pub text_block: usize,
    pub div_child: usize,
    pub div_child_button: usize,
    pub div_child_text: usize,
    pub into_any: usize,
    pub push: usize,
    pub children: usize,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub struct Builders {
    pub allocate: usize,
    pub switch_new: usize,
    pub switch_change: usize,
    pub switch_size: usize,
    pub switch_into_div: usize,
    pub button_new: usize,
    pub button_click: usize,
    pub button_size: usize,
    pub button_variant: usize,
    pub layout: Layout,
    pub svg: Result<SvgBuilders, String>,
    pub raster: Result<Raster, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterArg {
    Location,
    App,
}

#[derive(PartialEq)]
pub struct Raster {
    /// Builds the Img's image source from the path. Older builds do this inside the constructor.
    pub source: Option<usize>,
    pub construct: usize,
    pub add: usize,
    pub style_box: usize,
    pub last: RasterArg,
    pub object_fit: Option<usize>,
}

fn raster_object_fit(image: &Image, construct: usize, extent: usize) -> Option<usize> {
    if !cfg!(all(windows, target_arch = "x86_64")) || image.arm64 {
        return None;
    }
    let (_, end) = image.function_bounds(construct)?;
    // The Img constructor initializes the adjacent Contain and grayscale fields with one store.
    let (mut fits, mut finalize) = (Vec::new(), None);
    flow::walk::<()>(image, construct, end, |insn, state| {
        match insn.op {
            Op::Store { src, mem, size: 2, .. }
                if state.operand(src) == Value::Constant(1) && matches!(state.address(mem, 0), Value::Stack(_)) =>
            {
                fits.push(state.address(mem, 0));
            }
            Op::Call(target) if fits.len() == 1 && finalize.is_none() => {
                finalize = Some((target, fits[0], state.argument(2)));
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let ([_], Some((Target::Direct(finalizer), Value::Stack(fit), Value::Stack(img)))) = (&fits[..], finalize) else {
        return None;
    };
    let offset = fit - img;
    if offset <= 0 || offset + 8 > extent as i64 {
        return None;
    }
    // The finalizer copies the same word from the Img input to the Img output.
    ops::code(image, finalizer, finalizer + 0xc0)
        .windows(2)
        .any(|pair| {
            matches!(
                pair,
                [
                    Insn { op: Op::Load { dst, mem: load, size: 8, .. }, .. },
                    Insn { op: Op::Store { src: Operand::Reg(src), mem: store, size: 8, .. }, .. },
                ] if src == dst && load.offset == offset && store.offset == offset && store.base != load.base
            )
        })
        .then_some(offset as usize)
}

struct RasterCall {
    target: usize,
    output: Value,
    arguments: [Value; 3],
}

impl Raster {
    fn resolve(image: &Image, limit: usize) -> Result<Self, String> {
        const ASSET: &[u8] = b"features_ui/orbs/balance_widget_card_asset.png";
        // This use of the balance card's PNG constructs an embedded GPUI Img, sets its width and height, then adds
        // it directly to a Div. Newer builds turn the path into the image source first and pass that to the
        // constructor. Each step is the call that takes what the step before it wrote.
        let abi = arguments::abi(image).map_err(|_| "GPUI ABI unknown")?;
        let output = flow::output_register(abi);
        let registers = [
            argument_after_output(image, 0)?,
            argument_after_output(image, 1)?,
            argument_after_output(image, 2)?,
        ];
        let sites = image
            .find(ASSET)
            .into_iter()
            .flat_map(|literal| image.lea_refs(literal).into_iter().map(move |site| (literal, site)));
        choose(sites, Survivors::One, |(literal, site)| {
            let (start, end) = image.function_bounds(site).ok_or("asset use has no unwind info")?;
            // The builder calls are straight-line, so stop at the first branch after the asset.
            let mut calls = Vec::new();
            flow::walk::<()>(image, start, end.min(site + 0xa0), |insn, state| {
                match insn.op {
                    _ if insn.at < site => {}
                    Op::Call(_) => calls.extend(callee(image, insn).map(|target| RasterCall {
                        target,
                        output: state.value(output),
                        arguments: registers.map(|reg| state.value(reg)),
                    })),
                    Op::Jump(_) | Op::Branch(_) | Op::Return => return ControlFlow::Break(()),
                    _ => {}
                }
                ControlFlow::Continue(())
            });
            let next = |from: usize, value: Value| {
                calls[from + 1..]
                    .iter()
                    .position(|call| matches!(value, Value::Stack(_)) && call.arguments.contains(&value))
                    .map(|at| from + 1 + at)
            };
            let app = |value: Value| match value {
                Value::Address(_) => Some(RasterArg::Location),
                Value::Argument(_) | Value::Loaded { .. } => Some(RasterArg::App),
                _ => None,
            };
            let path = calls
                .iter()
                .position(|call| call.arguments[..2] == [Value::Address(literal), Value::Constant(ASSET.len() as u64)])
                .ok_or("asset not passed with its length")?;
            let (source, construct, slot) = if app(calls[path].arguments[2]).is_some() {
                (None, path, 2)
            } else {
                let built = calls[path].output;
                let construct = next(path, built)
                    .filter(|&at| calls[at].arguments[0] == built)
                    .ok_or("image source not passed to a constructor")?;
                (Some(calls[path].target), construct, 1)
            };
            let last = app(calls[construct].arguments[slot]).ok_or("constructor gets no app")?;
            let mut stages = [construct; 4];
            for stage in 1..stages.len() {
                stages[stage] = next(stages[stage - 1], calls[stages[stage - 1]].output).ok_or("Img not passed on")?;
            }
            let [construct, width, height, add] = stages.map(|at| calls[at].target);
            if last == RasterArg::App
                && !ops::code(image, construct, construct + 0x60)
                    .iter()
                    .take_while(|insn| !matches!(insn.op, Op::Call(_)))
                    .any(|insn| insn.reads & registers[slot].bit() != 0)
            {
                return Err("constructor ignores the app".to_owned());
            }
            let style_box = setter_field(image, width, limit)?;
            let secondary = setter_field(image, height, limit)?;
            let extent = if image.arm64 && image.read(image.base, 2) == Some(b"MZ") {
                let (_, end) = image.function_bounds(add).ok_or("Img add has no unwind info")?;
                let copy = flow::walk(image, add, end.min(add + 0x150), |insn, state| match insn.op {
                    Op::Call(Target::Direct(_)) => ControlFlow::Break([0, 1, 2].map(|n| state.argument(n))),
                    Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return => ControlFlow::Break([Value::Unknown; 3]),
                    _ => ControlFlow::Continue(()),
                });
                let Some([Value::Stack(_), Value::Argument(1), Value::Constant(size)]) = copy else {
                    return Err("Img copy missing".to_owned());
                };
                size as usize
            } else {
                immediate(image, add, 2)?
            };
            if secondary != style_box || style_box + 8 > extent || extent > limit {
                return Err("unsupported image layout".to_owned());
            }
            Ok(Self {
                source,
                construct,
                add,
                style_box,
                last,
                object_fit: raster_object_fit(image, construct, extent),
            })
        })
        .named("native raster image builders")
    }
}

#[derive(PartialEq)]
pub struct SvgBuilders {
    pub drawable: Option<usize>,
    pub new: usize,
    pub path: usize,
    pub into_any: usize,
    pub style_box: usize,
}

impl SvgBuilders {
    fn resolve(image: &Image, limit: usize) -> Result<Self, String> {
        let sites = image
            .find(b"features_ui/platform-spotify.svg")
            .into_iter()
            .flat_map(|address| image.lea_refs(address));
        choose(sites, Survivors::Agree, |spotify| {
            let new = (4..=6)
                .find_map(|len| match ops::code(image, spotify - len, spotify)[..] {
                    [insn] if insn.len == len => callee(image, &insn),
                    _ => None,
                })
                .ok_or("SVG constructor missing")?;
            let calls = direct_calls(image, spotify, 0x100, true)?;
            let [path, _, size, .., into_any] = calls.as_slice() else {
                return Err("SVG builders missing".to_owned());
            };
            let style_box = setter_field(image, *size, limit)?;
            let size = immediate(image, *into_any, 2)?;
            if style_box + 8 > size || size > limit {
                return Err("SVG builders use an unsupported layout".to_owned());
            }
            Ok(Self {
                new,
                path: *path,
                into_any: *into_any,
                style_box,
                drawable: Self::drawable(image, *into_any, size),
            })
        })
        .named("SVG builders")
    }

    fn drawable(image: &Image, into_any: usize, size: usize) -> Option<usize> {
        let mut tables = HashSet::new();
        for entry in std::iter::once(into_any).chain(image.callees(into_any, Callees::DIRECT_AND_SLOT_CALLS)) {
            let Some((start, end)) = image.function_bounds(entry) else {
                continue;
            };
            flow::walk_with_output::<()>(image, start, end, |insn, state| {
                if let Op::Store { mem, src, size: 8, .. } = insn.op
                    && state.address(mem, 0)
                        == (Value::Offset {
                            from: Holder::Output,
                            offset: 16,
                        })
                    && let Value::Address(table) = state.operand(src)
                    && image
                        .read_uint(table + 8, 8)
                        .is_some_and(|total| (size + 1..=size + 512).contains(&total))
                    && let Some(layout) = super::surface_resolver::drawable_method(image, table, 4)
                    && let Some((start, end)) = image.function_bounds(layout)
                {
                    let mut state_after_svg = false;
                    flow::walk::<()>(image, start, end, |insn, state| {
                        if let Op::Store { mem, size: 1, .. } = insn.op
                            && state.address(mem, 0)
                                == (Value::Offset {
                                    from: Holder::Argument(0),
                                    offset: size as i64,
                                })
                        {
                            state_after_svg = true;
                        }
                        ControlFlow::Continue(())
                    });
                    if state_after_svg {
                        tables.insert(table);
                    }
                }
                ControlFlow::Continue(())
            });
        }
        (tables.len() == 1).then(|| tables.into_iter().next()).flatten()
    }
}

#[allow(dead_code)]
pub struct Layout {
    pub size: usize,
    pub max_size: usize,
    pub margin: Option<usize>,
    pub flex_direction: Option<usize>,
    pub align_self: Option<usize>,
    pub padding: usize,
    pub gap: usize,
    pub align_items: usize,
    pub justify_content: usize,
    pub corner_radii: usize,
    pub box_shadow: Option<usize>,
    pub border_widths: usize,
    pub border_color: usize,
    pub background: usize,
    pub position: usize,
    pub inset: usize,
    pub text_color: usize,
    pub font_family: Option<usize>,
    pub font_size: usize,
    pub font_weight: usize,
    pub line_height: usize,
    pub white_space: usize,
    pub text_overflow: usize,
    pub line_clamp: usize,
    pub min_size: usize,
    pub overflow: usize,
    pub opacity: usize,
    pub flex_wrap: usize,
    pub flex_basis: usize,
    pub flex_grow: usize,
    pub flex_shrink: usize,
    pub display: usize,
    pub mouse_cursor: usize,
}

impl Layout {
    fn fields(image: &Image, formatter: usize) -> Result<HashMap<&[u8], usize>, String> {
        let (start, end) = image
            .function_bounds(formatter)
            .ok_or("style formatter bounds missing")?;
        let mut fields = HashMap::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            if insn.at > formatter
                && let Op::Call(_) = insn.op
                && let (Value::Address(name), Value::Constant(length)) = (state.argument(1), state.argument(2))
                && let Some(offset) = match state.argument(3) {
                    Value::Argument(0) => Some(0),
                    Value::Offset {
                        from: Holder::Argument(0),
                        offset,
                    } => usize::try_from(offset).ok(),
                    _ => None,
                }
                && let Some(field) = image.read(name, length as usize)
            {
                fields.insert(field, offset);
            }
            ControlFlow::Continue(())
        });
        Ok(fields)
    }

    pub(super) fn resolve(image: &Image) -> Result<Self, String> {
        let formatter = anchor(image, b"StyleRefinement")?;
        let fields = Self::fields(image, formatter)?;
        let at = |field: &[u8]| {
            fields
                .get(field)
                .copied()
                .ok_or_else(|| format!("style formatter field {} missing", String::from_utf8_lossy(field)))
        };
        let text = Self::fields(image, anchor(image, b"TextStyleRefinement")?)?;
        let text_base = at(b"text")?;
        let text_field = |name: &[u8]| {
            text.get(name)
                .map(|&at| text_base + at)
                .ok_or_else(|| format!("text formatter field {} missing", String::from_utf8_lossy(name)))
        };
        Ok(Self {
            size: at(b"size")?,
            max_size: at(b"max_size")?,
            margin: fields.get(&b"margin"[..]).copied(),
            flex_direction: fields.get(&b"flex_direction"[..]).copied(),
            align_self: fields.get(&b"align_self"[..]).copied(),
            padding: at(b"padding")?,
            gap: at(b"gap")?,
            align_items: at(b"align_items")?,
            justify_content: at(b"justify_content")?,
            corner_radii: at(b"corner_radii")?,
            box_shadow: fields.get(&b"box_shadow"[..]).copied(),
            border_widths: at(b"border_widths")?,
            border_color: at(b"border_color")?,
            background: at(b"background")?,
            position: at(b"position")?,
            inset: at(b"inset")?,
            text_color: text_field(b"color")?,
            font_family: text.get(&b"font_family"[..]).map(|&at| text_base + at),
            font_size: text_field(b"font_size")?,
            font_weight: text_field(b"font_weight")?,
            line_height: text_field(b"line_height")?,
            white_space: text_field(b"white_space")?,
            text_overflow: text_field(b"text_overflow")?,
            line_clamp: text_field(b"line_clamp")?,
            min_size: at(b"min_size")?,
            overflow: at(b"overflow")?,
            opacity: at(b"opacity")?,
            flex_wrap: at(b"flex_wrap")?,
            flex_basis: at(b"flex_basis")?,
            flex_grow: at(b"flex_grow")?,
            flex_shrink: at(b"flex_shrink")?,
            display: at(b"display")?,
            mouse_cursor: at(b"mouse_cursor")?,
        })
    }
}

pub fn abi(image: &Image) -> ([Register; 4], [Register; 4]) {
    if image.read(image.base, 2) != Some(&b"MZ"[..]) {
        (
            [Register::RDI, Register::RSI, Register::RDX, Register::RCX],
            [Register::EDI, Register::ESI, Register::EDX, Register::ECX],
        )
    } else {
        (
            [Register::RCX, Register::RDX, Register::R8, Register::R9],
            [Register::ECX, Register::EDX, Register::R8D, Register::R9D],
        )
    }
}

fn decode<'a>(image: &'a Image, start: usize, len: usize) -> Result<Decoder<'a>, String> {
    let code = image.read(start, len).ok_or("GPUI code outside image")?;
    Ok(Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE))
}

pub(super) fn unframed_entry(image: &Image, function: usize) -> usize {
    if image.arm64 {
        return function;
    }
    let Ok(mut code) = decode(image, function, 16) else {
        return function;
    };
    let push = code.decode();
    let frame = code.decode();
    let pop = code.decode();
    if push.code() == Code::Push_r64
        && push.op0_register() == Register::RBP
        && frame.mnemonic() == Mnemonic::Mov
        && frame.op0_register() == Register::RBP
        && frame.op1_register() == Register::RSP
        && pop.code() == Code::Pop_r64
        && pop.op0_register() == Register::RBP
    {
        return code.ip() as usize;
    }
    function
}

pub fn call_target(image: &Image, ins: &Instruction) -> Option<usize> {
    if ins.mnemonic() != Mnemonic::Call {
        return None;
    }
    branch_target(image, ins)
}

pub fn branch_target(image: &Image, ins: &Instruction) -> Option<usize> {
    image.branch_target(ins, Slots::InCode)
}

pub(super) fn decode_arm64(image: &Image, start: usize, len: usize) -> Result<Vec<(usize, Ins)>, String> {
    let code = image.read(start, len).ok_or("GPUI code outside image")?;
    Ok(code
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, bytes)| {
            let pc = start + i * 4;
            let word = u32::from_le_bytes(*bytes);
            (pc, arm64::decode(word, pc))
        })
        .collect())
}

// True if `target` is an LLVM machine-outlined epilogue (only loads/restores registers + stack and returns).
fn is_outlined_epilogue(image: &Image, target: usize) -> bool {
    let Ok(insns) = decode_arm64(image, target, 40) else {
        return false;
    };
    let mut restored = false;
    for &(_, ins) in &insns {
        match ins {
            Ins::Load { rn: 31, .. } | Ins::LoadPair { rn: 31, .. } => restored = true,
            Ins::Add {
                rd: 31,
                rn: 31,
                imm,
                flags: false,
            } if imm > 0 => restored = true,
            Ins::Ret => return restored,
            _ => return false,
        }
    }
    false
}

pub(super) fn callee(image: &Image, insn: &Insn) -> Option<usize> {
    match insn.op {
        Op::Call(Target::Direct(target)) if image.arm64 => unwrap_arm64_call(image, insn.at, target),
        Op::Call(Target::Direct(target)) => Some(target),
        Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
        _ => None,
    }
}

fn argument_after_output(image: &Image, n: usize) -> Result<Reg, String> {
    let abi = arguments::abi(image).map_err(|_| "GPUI ABI unknown")?;
    let output = flow::output_register(abi);
    flow::argument_registers(abi)
        .iter()
        .copied()
        .filter(|&reg| reg != output)
        .nth(n)
        .ok_or_else(|| format!("GPUI argument {n} is not in a register"))
}

// Unwraps LLVM AArch64 machine-outlined call wrappers and filters out pure register/stack-setup
// outlined snippets as well as __stubs thunks (like `_memcpy` for large struct moves).
pub(super) fn unwrap_arm64_call(image: &Image, caller: usize, mut target: usize) -> Option<usize> {
    let code = image.code()?;
    let is_callee_saved = |r: u8| (19..=28).contains(&r);
    let leads_outside_code = |mut dest: usize| -> bool {
        for _ in 0..3 {
            if !(code.base..code.base + code.size).contains(&dest) {
                return true;
            }
            let Ok(first) = decode_arm64(image, dest, 4) else {
                return false;
            };
            if let [(_, Ins::B(next))] = first[..] {
                dest = next;
            } else {
                return false;
            }
        }
        !(code.base..code.base + code.size).contains(&dest)
    };
    for hop in 0..4 {
        if !(code.base..code.base + code.size).contains(&target) {
            return None;
        }
        let insns = decode_arm64(image, target, 40).ok()?;
        if let [(_, first), (_, second), (_, third), ..] = insns[..]
            && let Some(dest) = arm64::veneer(first, second, third)
            && image.read(image.base, 2) == Some(b"MZ")
        {
            target = dest;
            continue;
        }
        let mut followed = None;
        let mut mutates_mem = false;
        let mut uses_caller_frame = false;
        let mut reads_arg_reg = false;
        let mut writes_x0 = false;
        for (i, &(_, ins)) in insns.iter().enumerate() {
            match ins {
                Ins::Ret => {
                    // Filter out LLVM machine-outlined snippets (always >= 1 insn before `ret`;
                    // keep bare `ret` no-op drop functions). Outlined snippets violate AArch64 PCS
                    // (touch caller's `sp`/`x29` or callee-saved regs, or return without writing
                    // `x0` or mutating memory, or neither read an arg reg nor write `x0`).
                    if hop == 0
                        && i > 0
                        && i < 8
                        && (uses_caller_frame
                            || (!writes_x0 && !mutates_mem)
                            || (!reads_arg_reg && !writes_x0)
                            || (i < 6 && !mutates_mem && caller.abs_diff(target) < 0x10_0000))
                    {
                        return None;
                    }
                    return Some(target);
                }
                Ins::B(dest)
                    if i == 0
                        || (i == 1 && matches!(insns[0].1, Ins::Mov { .. }))
                        || (i <= 3
                            && writes_x0
                            && !reads_arg_reg
                            && insns[..i].iter().all(|&(_, w)| matches!(w, Ins::Mov { .. })))
                        || (i < 10
                            && !mutates_mem
                            && (uses_caller_frame
                                || leads_outside_code(dest)
                                || caller.abs_diff(target) < 0x10_0000)) =>
                {
                    followed = Some(dest);
                    break;
                }
                Ins::B(_) => return Some(target),
                Ins::Bl(_) | Ins::Blr(_) | Ins::Br(_) | Ins::BCond { .. } | Ins::Cbz { .. } | Ins::Tbz { .. } => {
                    return Some(target);
                }
                Ins::Add {
                    rd: 31,
                    rn: 31,
                    imm,
                    flags: false,
                } if imm < 0 => return Some(target),
                Ins::StorePair { rt: 29, rt2: 30, .. } => return Some(target),
                Ins::Add { rd, rn, .. } => {
                    if rn == 31 || rn == 29 || rn == 8 || is_callee_saved(rn) || is_callee_saved(rd) {
                        uses_caller_frame = true;
                    }
                    if rn < 8 {
                        reads_arg_reg = true;
                    }
                    if rd == 0 {
                        writes_x0 = true;
                    }
                }
                Ins::MovReg { rd, rm } => {
                    if is_callee_saved(rd) || is_callee_saved(rm) || rm == 31 || rm == 29 {
                        uses_caller_frame = true;
                    }
                    if rm < 8 {
                        reads_arg_reg = true;
                    }
                    if rd == 0 {
                        writes_x0 = true;
                    }
                }
                Ins::Mov { rd, .. } | Ins::Adrp { rd, .. } | Ins::Adr { rd, .. } => {
                    if is_callee_saved(rd) {
                        uses_caller_frame = true;
                    }
                    if rd == 0 {
                        writes_x0 = true;
                    }
                }
                Ins::Load { rt, rn, simd, .. } => {
                    if rn == 31 || rn == 29 || is_callee_saved(rn) || (!simd && is_callee_saved(rt)) {
                        uses_caller_frame = true;
                    }
                    if rn < 8 {
                        reads_arg_reg = true;
                    }
                    if !simd && rt == 0 {
                        writes_x0 = true;
                    }
                }
                Ins::LoadPair { rt, rt2, rn, simd, .. } => {
                    if rn == 31
                        || rn == 29
                        || is_callee_saved(rn)
                        || (!simd && (is_callee_saved(rt) || is_callee_saved(rt2)))
                    {
                        uses_caller_frame = true;
                    }
                    if rn < 8 {
                        reads_arg_reg = true;
                    }
                    if !simd && (rt == 0 || rt2 == 0) {
                        writes_x0 = true;
                    }
                }
                Ins::Store { rn, rt, simd, .. } => {
                    if rn == 31 || rn == 29 || is_callee_saved(rn) || (!simd && is_callee_saved(rt)) {
                        uses_caller_frame = true;
                    }
                    if rn < 8 {
                        reads_arg_reg = true;
                    }
                    if rn != 31 {
                        mutates_mem = true;
                    }
                }
                Ins::StorePair { rn, rt, rt2, simd, .. } => {
                    if rn == 31
                        || rn == 29
                        || is_callee_saved(rn)
                        || (!simd && (is_callee_saved(rt) || is_callee_saved(rt2)))
                    {
                        uses_caller_frame = true;
                    }
                    if rn < 8 {
                        reads_arg_reg = true;
                    }
                    if rn != 31 {
                        mutates_mem = true;
                    }
                }
                _ => {}
            }
        }
        match followed {
            Some(dest) => target = dest,
            None => return Some(target),
        }
    }
    (code.base..code.base + code.size).contains(&target).then_some(target)
}

pub fn direct_calls(image: &Image, start: usize, len: usize, through_return: bool) -> Result<Vec<usize>, String> {
    if image.arm64 {
        let mut calls = Vec::new();
        for (pc, ins) in decode_arm64(image, start, len)? {
            match ins {
                Ins::Ret if through_return => break,
                Ins::B(target) if through_return && is_outlined_epilogue(image, target) => break,
                Ins::Bl(target) => {
                    if let Some(real) = unwrap_arm64_call(image, pc, target) {
                        calls.push(real);
                    }
                }
                _ => {}
            }
        }
        return Ok(calls);
    }
    Ok(decode(image, start, len)?
        .into_iter()
        .take_while(|ins| !through_return || ins.mnemonic() != Mnemonic::Ret)
        .filter_map(|ins| call_target(image, &ins))
        .collect())
}

// The vendored GPUI crate is gpui-pre up to 2.0.101605 and gpui from 2.0.101700.
pub(crate) fn gpui_functions_at_column(image: &Image, file: &str, col: u32) -> Vec<(usize, usize)> {
    let mut functions: Vec<_> = ["gpui-pre/src/", "gpui/src/"]
        .into_iter()
        .flat_map(|krate| image.functions_at_column(format!("{krate}{file}").as_bytes(), col))
        .collect();
    functions.sort_unstable();
    functions.dedup();
    functions
}

pub fn anchor(image: &Image, key: &[u8]) -> Result<usize, String> {
    let sites: Vec<_> = image
        .find(key)
        .into_iter()
        .flat_map(|addr| image.lea_refs(addr))
        .collect();
    match sites.as_slice() {
        [] => Err(format!("GPUI anchor {:?} is missing", String::from_utf8_lossy(key))),
        [site] => Ok(*site),
        sites => Err(format!(
            "GPUI anchor {:?} is ambiguous ({} leas)",
            String::from_utf8_lossy(key),
            sites.len()
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Base {
    pub x86: Register,
    pub arm64: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldRead {
    Load { at: usize, offset: usize, size: usize },
    Other { at: usize },
    Escape { at: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldRefusal {
    OutsideImage {
        start: usize,
    },
    NoRead {
        start: usize,
    },
    SeveralReads {
        start: usize,
        reads: usize,
    },
    NotALoad {
        at: usize,
    },
    Escape {
        at: usize,
    },
    Width {
        at: usize,
        loaded: usize,
        expected: usize,
    },
    OutsideFields {
        at: usize,
        offset: usize,
        fields: Range<usize>,
    },
    Misaligned {
        at: usize,
        offset: usize,
        size: usize,
    },
}

impl FieldRefusal {
    pub fn describe(&self, what: &str) -> String {
        match self {
            FieldRefusal::OutsideImage { start } => format!("{what} code at {start:#x} lies outside the image."),
            FieldRefusal::NoRead { start } => format!("{what} reads no field through its base after {start:#x}."),
            FieldRefusal::SeveralReads { start, reads } => {
                format!("{what} reads its base {reads} times after {start:#x}, not once.")
            }
            FieldRefusal::NotALoad { at } => {
                format!("{what} reads its base at {at:#x} with an instruction that is not a plain load.")
            }
            FieldRefusal::Escape { at } => {
                format!("{what} passes its base on at {at:#x} in a way the scan cannot follow.")
            }
            FieldRefusal::Width { at, loaded, expected } => {
                format!("{what} loads {loaded} bytes at {at:#x}, not {expected}.")
            }
            FieldRefusal::OutsideFields { at, offset, fields } => {
                format!("{what} loads field {offset:#x} at {at:#x}, outside {fields:#x?}.")
            }
            FieldRefusal::Misaligned { at, offset, size } => {
                format!("{what} loads field {offset:#x} at {at:#x}, not aligned to its {size} bytes.")
            }
        }
    }
}

const SETTER_WINDOW: usize = 0x150;
const POINTER: usize = size_of::<usize>();

fn setter_self(image: &Image) -> Base {
    Base {
        x86: abi(image).0[1],
        arm64: 0,
    }
}

fn setter_field(image: &Image, setter: usize, limit: usize) -> Result<usize, String> {
    field_load(image, setter, SETTER_WINDOW, setter_self(image), POINTER, 0..limit)
        .map_err(|refusal| refusal.describe("GPUI setter"))
}

pub fn field_load(
    image: &Image,
    start: usize,
    len: usize,
    base: Base,
    size: usize,
    fields: Range<usize>,
) -> Result<usize, FieldRefusal> {
    let base = if image.arm64 {
        Some(Reg(base.arm64))
    } else {
        ops::x86_reg(base.x86)
    };
    let reads = base
        .and_then(|base| field_reads(image, start, len, base))
        .ok_or(FieldRefusal::OutsideImage { start })?;
    if let Some(&FieldRead::Escape { at }) = reads.last() {
        return Err(FieldRefusal::Escape { at });
    }
    let (at, offset, loaded) = match reads[..] {
        [] => return Err(FieldRefusal::NoRead { start }),
        [FieldRead::Load { at, offset, size }] => (at, offset, size),
        [FieldRead::Other { at }] => return Err(FieldRefusal::NotALoad { at }),
        _ => {
            return Err(FieldRefusal::SeveralReads {
                start,
                reads: reads.len(),
            });
        }
    };
    if loaded != size {
        return Err(FieldRefusal::Width {
            at,
            loaded,
            expected: size,
        });
    }
    if !fields.contains(&offset) {
        return Err(FieldRefusal::OutsideFields { at, offset, fields });
    }
    if offset % size != 0 {
        return Err(FieldRefusal::Misaligned { at, offset, size });
    }
    Ok(offset)
}

fn field_reads(image: &Image, start: usize, len: usize, base: Reg) -> Option<Vec<FieldRead>> {
    image.read(start, len)?;
    let mut copies = base.bit();
    let mut reads = Vec::new();
    for insn in ops::code(image, start, start + len) {
        let at = insn.at;
        let tracked = |reg: Reg| copies & reg.bit() != 0;
        let through = insn
            .mem
            .filter(|_| !matches!(insn.op, Op::Add { .. } | Op::Index { .. }))
            .and_then(|mem| mem.base)
            .filter(|&base| tracked(base));
        let read = match insn.op {
            Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap => break,
            Op::Load {
                dst,
                pair: None,
                mem:
                    Mem {
                        base: Some(base),
                        offset,
                        mode: Addressing::Offset,
                    },
                size,
            } if tracked(base) && dst.0 < 32 && offset >= 0 => Some(FieldRead::Load {
                at,
                offset: offset as usize,
                size: usize::from(size),
            }),
            Op::Move { src, .. } if tracked(src) => None,
            Op::Store { src, pair, .. }
                if matches!(src, Operand::Reg(src) if tracked(src)) || pair.is_some_and(tracked) =>
            {
                reads.push(FieldRead::Escape { at });
                break;
            }
            Op::Store { .. } => None,
            Op::LoadIndexed { base, index, .. } if !tracked(index) && base.is_some_and(tracked) => {
                Some(FieldRead::Other { at })
            }
            _ if insn.reads & copies & !through.map_or(0, Reg::bit) != 0 => {
                reads.push(FieldRead::Escape { at });
                break;
            }
            _ => through.map(|_| FieldRead::Other { at }),
        };
        reads.extend(read);
        let copied = match insn.op {
            Op::Move { dst, src } if tracked(src) => dst.bit(),
            _ => 0,
        };
        copies = copies & !insn.writes | copied;
        if copies == 0 {
            break;
        }
    }
    Some(reads)
}

fn immediate(image: &Image, func: usize, argument: usize) -> Result<usize, String> {
    let abi = arguments::abi(image).map_err(|_| "GPUI setter ABI unknown")?;
    let register = flow::argument_registers(abi)[argument];
    image.read(func, 0x150).ok_or("GPUI code outside image")?;
    ops::code(image, func, func + 0x150)
        .into_iter()
        .find_map(|insn| match insn.op {
            Op::Immediate { dst, value } if dst == register && value != 0 => Some(value as usize),
            _ => None,
        })
        .ok_or_else(|| "GPUI setter size missing".to_owned())
}

pub(super) fn callback_layout(image: &Image, setter: usize) -> Result<(usize, usize), String> {
    // The two stores after the allocator put the Rc data and vtable in the
    // widget. The widget is then copied out by its size.
    let (mut data, mut vtable) = (None, None);
    flow::walk_outlined(image, Returns::InRegister, setter, setter + 0x150, |insn, state| {
        let size = match insn.op {
            Op::Store {
                src: Operand::Reg(src),
                pair: None,
                mem:
                    Mem {
                        base: Some(base),
                        offset,
                        mode: Addressing::Offset,
                    },
                size: 8,
            } if offset > 0 => {
                match state.value(src) {
                    Value::Address(_) => {
                        vtable = data
                            .filter(|&data| data == (base, offset - 8))
                            .map(|(_, data)| (data, offset));
                    }
                    _ => data = Some((base, offset)),
                }
                None
            }
            Op::Copy { count, size, .. } => match state.value(count) {
                Value::Constant(count) => count.checked_mul(u64::from(size)),
                _ => None,
            },
            Op::Call(_) | Op::Jump(Target::Direct(_)) => match state.argument(2) {
                Value::Constant(size) => Some(size),
                _ => None,
            },
            _ => None,
        };
        let (Some(size), Some((data, stored))) = (size, vtable) else {
            return ControlFlow::Continue(());
        };
        if (stored as u64).checked_add(8).is_some_and(|end| end <= size) {
            return ControlFlow::Break((data as usize, size as usize));
        }
        vtable = None;
        ControlFlow::Continue(())
    })
    .ok_or_else(|| "GPUI callback setter stores missing".to_owned())
}

pub fn install(image: &Image) -> Result<(), String> {
    if BASICS.get().is_some() {
        return Ok(());
    }
    let basics = basics(image)?;
    BASICS
        .set(basics)
        .map_err(|_| "GPUI builders already located".to_owned())
}

pub(crate) fn settings_row_calls(image: &Image) -> Result<(usize, Vec<usize>), String> {
    let token = anchor(image, b"External token")?;
    let divs: Vec<usize> = image
        .locations_in_file(b"settings/user/phoenix.rs")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let row = direct_calls(image, token, 0x100, false)?
        .into_iter()
        .find(|&call| {
            image
                .function_bounds(call)
                .is_some_and(|(start, end)| divs.iter().any(|site| (start..end).contains(site)))
        })
        .ok_or("External token row builders missing")?;
    Ok((row, direct_calls(image, row, 0x300, true)?))
}

pub(crate) fn basics(image: &Image) -> Result<Basics, String> {
    let sign_in = anchor(image, b"phoenix-updates-sign-in")?;
    let (row, calls) = settings_row_calls(image)?;
    let [
        div_new,
        _,
        pad_axes,
        div_flex,
        _,
        _,
        _,
        _,
        text_block,
        ..,
        div_child_button,
        div_child,
    ] = calls.as_slice()
    else {
        return Err("Settings row builders missing".to_owned());
    };
    let style_mut = *direct_calls(image, *pad_axes, 0x60, true)?
        .first()
        .ok_or("ActionRow style accessor missing")?;

    let parties: Vec<usize> = image
        .find(b"party-mode-settings")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let formed = argument_after_output(image, 0)?;
    let (location, flex_col) = parties
        .iter()
        .find_map(|&party| {
            let mut addresses = Vec::new();
            flow::walk::<()>(image, image.function_start(party)?, party, |insn, state| {
                let address = match insn.op {
                    Op::Address { dst, target } => Some((dst, target)),
                    Op::Add { dst, src, imm } if imm >= 0 => match state.value(src) {
                        Value::Address(page) => Some((dst, page.wrapping_add(imm as usize))),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((dst, at)) = address
                    && dst == formed
                    && insn.at + 0x180 >= party
                {
                    addresses.push((insn.at, at));
                }
                ControlFlow::Continue(())
            });
            addresses.into_iter().rev().find_map(|(site, at)| {
                match direct_calls(image, site, party - site, false).ok()?.as_slice() {
                    [new, flex, flex_col, ..] if new == div_new => Some((at, (flex == div_flex).then_some(*flex_col))),
                    _ => None,
                }
            })
        })
        .or_else(|| {
            flow::walk(image, row, row + 0x300, |insn, state| {
                if callee(image, insn) == Some(*div_new)
                    && let Value::Address(location) = state.value(formed)
                {
                    return ControlFlow::Break((location, None));
                }
                ControlFlow::Continue(())
            })
        })
        .ok_or("Div source location missing")?;
    let flex_col = if let Some(column) = flex_col {
        column
    } else {
        let fields = Layout::fields(image, anchor(image, b"StyleRefinement")?)?;
        let direction = *fields.get(&b"flex_direction"[..]).ok_or("flex_direction missing")?;
        let mut checked = std::collections::HashSet::new();
        super::modal::callers(image, *div_flex)
            .into_iter()
            .find_map(|site| {
                let calls = direct_calls(image, site, 0x60, true).ok()?;
                let [flex, column, ..] = calls.as_slice() else {
                    return None;
                };
                if flex != div_flex || !checked.insert(*column) {
                    return None;
                }
                let (start, end) = image.function_bounds(*column).filter(|&(start, _)| start == *column)?;
                flow::walk(image, start, end.min(start + 0xc0), |insn, state| {
                    if let Op::Store { mem, size: 1, src, .. } = insn.op
                        && mem.accessed() == direction as i64
                        && state.operand(src) == Value::Constant(1)
                    {
                        return ControlFlow::Break(*column);
                    }
                    ControlFlow::Continue(())
                })
            })
            .ok_or("Div column builder missing")?
    };

    let calls = direct_calls(image, *div_child, 0x80, true)?;
    let [into_any, push, ..] = calls.as_slice() else {
        return Err("native Div child storage missing".to_owned());
    };
    let children = flow::walk(image, *div_child, *div_child + 0x80, |insn, state| {
        if callee(image, insn) != Some(*push) {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break(match state.argument(0) {
            Value::Offset { offset, .. } if offset >= 0 => Some(offset as usize),
            _ => None,
        })
    })
    .flatten()
    .ok_or("Div child storage field missing")?;
    let mut texts: Vec<usize> = super::modal::callers(image, *push)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .filter(|function| function != div_child)
        .collect();
    texts.sort_unstable();
    texts.dedup();
    texts.retain(|&function| {
        let Ok(calls) = direct_calls(image, function, 0xd0, true) else {
            return false;
        };
        let [convert, sibling, ..] = calls.as_slice() else {
            return false;
        };
        if sibling != push || convert == into_any {
            return false;
        }
        let compares: Vec<i64> = ops::code(image, *convert, *convert + 0xe0)
            .into_iter()
            .take_while(|insn| !matches!(insn.op, Op::Return | Op::Jump(Target::Direct(_))))
            .filter_map(|insn| match insn.flags {
                Flags::Compared(Compared {
                    rhs: Operand::Imm(imm),
                    and: false,
                    ..
                }) => Some(imm),
                _ => None,
            })
            .collect();
        compares.contains(&0xff) && compares.contains(&0x19)
    });
    let [div_child_text] = texts[..] else {
        return Err(format!(
            "Div SharedString child builder not unique ({} matches)",
            texts.len()
        ));
    };

    Ok(Basics {
        sign_in,
        div_new: *div_new,
        location,
        div_flex: *div_flex,
        flex_col,
        style_mut,
        text_block: *text_block,
        div_child: *div_child,
        div_child_button: *div_child_button,
        div_child_text,
        into_any: *into_any,
        push: *push,
        children,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bound {
    pub at: usize,
    pub limit: u32,
}

pub struct TableRead {
    pub start: usize,
    pub ends: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionView {
    Argument,
    Captured,
}

pub struct Sidebar {
    pub render: usize,
    pub view: SectionView,
    pub nav: usize,
    pub page_at: usize,
    pub label: usize,
    pub label_ctor: usize,
    pub normalize: usize,
    pub parent: usize,
    pub page_name: usize,
    pub write_str: usize,
    pub table: usize,
    pub table_end: usize,
    pub entry: usize,
    pub table_reads: Vec<TableRead>,
    pub native_starts: Vec<usize>,
    pub bounds: Vec<Bound>,
    pub last_section: u8,
    pub last_native_page: u8,
    pub last_section_tests: Vec<usize>,
    pub icon_table: usize,
    pub icon_sites: Vec<usize>,
    pub icon_offset_sites: Vec<usize>,
    pub icons: Vec<u16>,
}

// The gear menu ids each row `settings-{page:?}`, and that Debug impl indexes its name tables unchecked.
fn page_names(image: &Image) -> Result<Vec<(usize, usize)>, String> {
    let code = image.code().ok_or("executable code range missing")?;
    let mut page_names = Vec::new();
    for site in image
        .find(b"settings-logout")
        .into_iter()
        .flat_map(|logout| image.lea_refs(logout))
    {
        let (start, end) = image
            .function_bounds(site)
            .ok_or("settings gear menu outside a function")?;
        for (_, function) in flow::addresses(image, start, end) {
            if !(code.base..code.base + code.size).contains(&function) {
                continue;
            }
            let (mut reads_page, mut tables) = (false, 0);
            let write_str = flow::walk(image, function, function + 0x40, |insn, state| {
                match insn.op {
                    Op::Jump(Target::Direct(at)) => return ControlFlow::Break(Some(at)),
                    Op::Jump(Target::Slot(slot)) => return ControlFlow::Break(image.slot(slot, Slots::InCode)),
                    Op::Jump(_) | Op::Return => return ControlFlow::Break(None),
                    Op::Load { mem, size: 1, .. } => {
                        reads_page |= matches!(
                            state.load(mem, 0, 1),
                            Value::Loaded {
                                from: Holder::Argument(0),
                                ..
                            }
                        );
                    }
                    Op::Address { .. } => tables += 1,
                    Op::Add { src, .. } if matches!(state.value(src), Value::Address(_)) => tables += 1,
                    _ => {}
                }
                ControlFlow::Continue(())
            })
            .flatten();
            if let (true, 2, Some(write_str)) = (reads_page, tables, write_str) {
                page_names.push((function, write_str));
            }
        }
    }
    Ok(page_names)
}

fn page_read(image: &Image, function: usize, arg: Reg) -> Option<usize> {
    let mut copies = arg.bit();
    flow::walk_outlined(image, Returns::InRegister, function, function + 0x200, |insn, _| {
        let mem = match insn.op {
            Op::Load {
                dst,
                pair: None,
                mem,
                size: 1,
            } if dst.0 < 32 => Some(mem),
            Op::Compare {
                lhs: Operand::Mem(mem), ..
            } if matches!(
                insn.flags,
                Flags::Compared(Compared {
                    and: false,
                    size: 1,
                    ..
                })
            ) =>
            {
                Some(mem)
            }
            _ => None,
        };
        if let Some(Mem {
            base: Some(base),
            offset: offset @ 0..,
            mode: Addressing::Offset,
        }) = mem
            && copies & base.bit() != 0
        {
            return ControlFlow::Break(offset as usize);
        }
        let copied = match insn.op {
            Op::Move { dst, src } if copies & src.bit() != 0 => dst.bit(),
            _ => 0,
        };
        copies = copies & !insn.writes | copied;
        ControlFlow::Continue(())
    })
}

const SECTIONS: usize = 6;
const ENTRY: usize = 0x40;

#[derive(Debug, PartialEq)]
enum LogOut {
    Index(usize),
    Offset(usize),
}

#[derive(Debug, PartialEq)]
enum TableUse {
    Rows,
    End,
    LogOut(LogOut),
    Unmoved(LogOut),
    Unknown,
}

fn last_section_index(ins: &Instruction) -> Option<usize> {
    (ins.code() == Code::Cmp_rm64_imm8 && ins.immediate8to64() == SECTIONS as i64 - 1)
        .then(|| ins.next_ip() as usize - 1)
}

fn steps(ins: &Instruction, register: Register, stride: u64) -> bool {
    ins.op0_kind() == OpKind::Register
        && ins.op0_register() == register
        && match ins.mnemonic() {
            Mnemonic::Inc => stride == 1,
            Mnemonic::Add => {
                matches!(ins.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64) && ins.immediate(1) == stride
            }
            _ => false,
        }
}

fn jumped_over(region: &[Instruction], head: u64, step: u64) -> bool {
    let end = region.last().map_or(head, Instruction::next_ip);
    region.iter().any(|ins| match ins.flow_control() {
        FlowControl::IndirectBranch => true,
        FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
            let (at, to) = (ins.ip(), ins.near_branch_target());
            if to == head {
                at < step
            } else if to < head || to >= end {
                false
            } else {
                (at < step && to > step) || (at > step && to <= step)
            }
        }
        _ => false,
    })
}

fn counts(
    info: &mut InstructionInfoFactory,
    region: &[Instruction],
    head: u64,
    register: Register,
    stride: u64,
) -> bool {
    let mut writes = region.iter().filter(|&ins| {
        info.info(ins).used_registers().iter().any(|used| {
            used.register().full_register() == register
                && matches!(
                    used.access(),
                    OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                )
        })
    });
    match (writes.next(), writes.next()) {
        (Some(step), None) => steps(step, register, stride) && !jumped_over(region, head, step.ip()),
        _ => false,
    }
}

fn pushes_log_out(ins: &Instruction) -> bool {
    ins.code() == Code::Mov_rm8_imm8 && ins.immediate8() == 0xff && ins.memory_index() != Register::None
}

fn log_out_test(code: &[Instruction], site: usize, bounds: &[usize]) -> Option<LogOut> {
    code.iter().enumerate().find_map(|(at, head)| {
        if (head.ip() as usize) < site
            || head.code() != Code::Cmp_rm64_imm32
            || head.op0_kind() != OpKind::Register
            || !bounds.contains(&(head.next_ip() as usize - 4))
        {
            return None;
        }
        let entries = head.op0_register();
        let back = at
            + 1
            + code[at + 1..].iter().position(|ins| {
                ins.mnemonic() == Mnemonic::Jmp
                    && ins.op0_kind() == OpKind::NearBranch64
                    && ins.near_branch_target() == head.ip()
            })?;
        let last = at
            + 1
            + code[at + 1..].iter().rposition(|ins| {
                matches!(
                    ins.flow_control(),
                    FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch
                ) && ins.near_branch_target() == head.ip()
            })?;
        let body = &code[at + 1..=back];
        let region = &code[at + 1..=last];
        let mut info = InstructionInfoFactory::new();
        if !counts(&mut info, region, head.ip(), entries, ENTRY as u64) {
            return None;
        }
        body.windows(2).enumerate().find_map(|(index, pair)| {
            let [test, branch] = pair else { return None };
            let skip = branch.near_branch_target() as usize;
            let selected = branch.mnemonic() == Mnemonic::Jne
                && skip > branch.ip() as usize
                && body[index + 2..]
                    .iter()
                    .take_while(|ins| (ins.ip() as usize) < skip)
                    .any(pushes_log_out);
            if !selected || test.op0_kind() != OpKind::Register {
                return None;
            }
            let register = test.op0_register();
            let offset = (SECTIONS - 1) * ENTRY..SECTIONS * ENTRY;
            match last_section_index(test) {
                Some(at) => counts(&mut info, region, head.ip(), register, 1).then_some(LogOut::Index(at)),
                None => (test.code() == Code::Cmp_rm64_imm32
                    && register == entries
                    && offset.contains(&(test.immediate32to64() as usize)))
                .then(|| LogOut::Offset(test.next_ip() as usize - 4)),
            }
        })
    })
}

fn table_use(code: &[Instruction], site: usize, rows: bool, ends: bool, bounds: &[usize]) -> TableUse {
    match (rows || ends, log_out_test(code, site, bounds)) {
        (true, Some(test)) => TableUse::Unmoved(test),
        (false, Some(test)) => TableUse::LogOut(test),
        (true, None) if rows => TableUse::Rows,
        (true, None) => TableUse::End,
        (false, None) => TableUse::Unknown,
    }
}

fn native_starts(native: Vec<(usize, usize)>, moved: &HashSet<usize>) -> Result<Vec<usize>, String> {
    if let Some(&(site, function)) = native.iter().find(|(_, function)| moved.contains(function)) {
        return Err(format!(
            "settings section table read at {site:#x} is unknown and shares the function at {function:#x} with a moved read"
        ));
    }
    Ok(native.into_iter().map(|(site, _)| site).collect())
}

fn row_last_section_tests(code: &[Instruction]) -> Vec<usize> {
    code.iter()
        .enumerate()
        .filter_map(|(at, ins)| {
            let divider = code[at + 1..].iter().take(3).any(|next| {
                next.code() == Code::Mov_rm32_imm32 && next.op0_kind() == OpKind::Memory && next.immediate32() == 7
            });
            last_section_index(ins).filter(|_| divider)
        })
        .collect()
}

pub(super) fn section_renderer(image: &Image) -> Result<usize, String> {
    image
        .choose_in_file(
            &[b"settings/user/host/section.rs"],
            38,
            Survivors::One,
            |(render, _)| Ok(render),
        )
        .named("settings section renderer")
}

pub fn sidebar(image: &Image, icons: &[&str]) -> Result<Sidebar, String> {
    let render = section_renderer(image)?;
    let cpu = arguments::abi(image).map_err(|_| "settings section ABI unknown")?;
    let (args, _) = abi(image);
    let bytes = if args[0] == Register::RDI {
        [Register::DIL, Register::SIL]
    } else {
        [Register::CL, Register::DL]
    };

    let (page_at, view) = match page_read(image, render, argument_after_output(image, 0)?) {
        Some(page_at) => (page_at, SectionView::Argument),
        None => {
            let mut views = Vec::new();
            let call = flow::walk_with_output(image, render, render + 0x200, |insn, state| {
                if let Op::Load { dst, mem, size: 8, .. } = insn.op
                    && let Value::Loaded {
                        from: Holder::Argument(1),
                        offset,
                        size: 8,
                    } = state.load(mem, 0, 8)
                {
                    views.push((dst, insn.next(), offset as usize));
                }
                if !matches!(insn.op, Op::Call(_)) {
                    return ControlFlow::Continue(());
                }
                match (state.argument(0), state.argument(1)) {
                    (
                        Value::Loaded {
                            from: Holder::Argument(1),
                            offset: window,
                            size: 8,
                        },
                        Value::Loaded {
                            from:
                                Holder::Loaded {
                                    from: flow::Root::Argument(1),
                                    offset: cx,
                                },
                            offset: 0,
                            size: 8,
                        },
                    ) => ControlFlow::Break((window as usize, cx as usize)),
                    _ => ControlFlow::Continue(()),
                }
            });
            let (window, cx) = call.ok_or("settings section window and context missing")?;
            let (page_at, view) = views
                .into_iter()
                .find_map(|(reg, after, at)| Some((page_read(image, after, reg)?, at)))
                .ok_or("settings active page field missing")?;
            if (view, window, cx) != (0, 0x18, 0x20) {
                return Err(format!(
                    "settings section captures moved: view at {view:#x}, window at {window:#x}, context at {cx:#x}"
                ));
            }
            (page_at, SectionView::Captured)
        }
    };

    // The settings view stores a new page byte, then calls the nav bridge.
    let stores: Vec<(usize, usize)> = if image.arm64 {
        let code = image.code().ok_or("executable code range missing")?;
        let words = code.read(code.base, code.size).ok_or("code outside image")?;
        words
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, word)| (code.base + i * 4, u32::from_le_bytes(*word)))
            .filter(|&(pc, word)| {
                matches!(
                    arm64::decode(word, pc),
                    Ins::Store {
                        offset,
                        size: 1,
                        mode: Addressing::Offset,
                        simd: false,
                        ..
                    } if offset as usize == page_at
                )
            })
            .map(|(pc, _)| (pc, pc + 4))
            .collect()
    } else {
        let page_hits = if cfg!(windows) {
            image.byte_store_offsets(page_at)
        } else {
            image.find_code(&(page_at as u32).to_le_bytes())
        };
        page_hits
            .unwrap_or_default()
            .into_iter()
            .flat_map(|hit| [(hit.wrapping_sub(2), hit + 4), (hit.wrapping_sub(3), hit + 4)])
            .collect()
    };
    let nav = choose(stores, Survivors::Agree, |(store, next)| {
        let code = ops::code(image, store, store + 0x30);
        let stored = code.first().is_some_and(|insn| {
            insn.next() == next
                && matches!(
                    insn.op,
                    Op::Store {
                        pair: None,
                        mem: Mem {
                            base: Some(base),
                            offset,
                            mode: Addressing::Offset,
                        },
                        size: 1,
                        ..
                    } if base != Reg::SP && base != flow::frame_register(cpu) && offset as usize == page_at
                )
        });
        if !stored {
            return Err(format!("no page store at {store:#x}"));
        }
        let mut nav = None;
        for insn in &code[1..] {
            match insn.op {
                Op::Call(_) => nav = callee(image, insn),
                Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap => break,
                _ => {}
            }
            if nav.is_some() {
                break;
            }
        }
        let nav = nav.ok_or_else(|| format!("no call after the page store at {store:#x}"))?;
        if page_read(image, nav, flow::argument_registers(cpu)[0]) != Some(page_at) {
            return Err(format!("{nav:#x} reads another page field"));
        }
        Ok(nav)
    })
    .named("settings nav bridge")?;
    if image.arm64 {
        return sidebar_arm64(image, render, page_at, nav, icons);
    }

    let mut loops = Vec::new();
    for id in image.find(b"USER_SETTINGS_USER_SECTION") {
        for slot in image.find(&id.to_le_bytes()) {
            for site in image.lea_refs(slot - 8) {
                let Some((start, end)) = image.function_bounds(site) else {
                    continue;
                };
                if loops.iter().any(|&(_, function, _)| function == start) {
                    continue;
                }
                let code: Vec<_> = decode(image, start, end - start)?.into_iter().collect();
                if !row_last_section_tests(&code).is_empty() {
                    loops.push((slot - 8, start, site));
                }
            }
        }
    }
    let [(table, _, row_loop)] = loops[..] else {
        return Err(format!("settings section table not unique ({} matches)", loops.len()));
    };
    let is_section = |entry: usize| {
        let word = |i: usize| {
            image
                .read(entry + i * 8, 8)
                .and_then(|bytes| bytes.try_into().ok())
                .map(usize::from_le_bytes)
        };
        let text = |i: usize| {
            word(i)
                .zip(word(i + 1).filter(|len| (1..0x100).contains(len)))
                .and_then(|(ptr, len)| image.read(ptr, len))
                .is_some_and(|text| text.iter().all(|byte| (0x20..0x7f).contains(byte)))
        };
        word(0).is_some_and(|flag| flag <= 1) && text(1) && text(3)
    };
    let sections = (0..=SECTIONS).take_while(|&i| is_section(table + i * ENTRY)).count();
    if sections != SECTIONS {
        return Err(format!("settings has {sections} native sections, not {SECTIONS}"));
    }
    let table_end = table + sections * ENTRY;
    let word = |at: usize| {
        image
            .read(at, 8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(usize::from_le_bytes)
    };
    let mut last_native_page = 0;
    for section in (table..table_end).step_by(ENTRY) {
        let pages = word(section + 0x30)
            .zip(word(section + 0x38).filter(|count| (1..0x100).contains(count)))
            .and_then(|(pages, count)| image.read(pages, count))
            .ok_or_else(|| format!("settings section at {section:#x} has no readable page list"))?;
        last_native_page = pages.iter().copied().fold(last_native_page, u8::max);
    }

    let (rows, rows_end) = image
        .function_bounds(row_loop)
        .ok_or("settings row builder outside a function")?;
    let (mut table_reads, mut native) = (Vec::new(), Vec::new());
    let mut bounds = Vec::new();
    let mut last_section_tests = Vec::new();
    let mut moved = HashSet::from([rows]);
    for site in image.lea_refs(table) {
        let (function, end) = image
            .function_bounds(site)
            .ok_or("settings table loader outside a function")?;
        let code: Vec<_> = decode(image, function, end - function)?.into_iter().collect();
        let site_bounds: Vec<Bound> = code
            .iter()
            .filter(|ins| {
                let ip = ins.ip() as usize;
                ip + 0x20 >= site
                    && ip < site + 0x60
                    && ins.mnemonic() == Mnemonic::Cmp
                    && ins.op1_kind() == OpKind::Immediate32to64
                    && ((sections - 1) * ENTRY..=(sections + 1) * ENTRY).contains(&(ins.immediate32to64() as usize))
                    && ins.immediate32to64() % 8 == 0
            })
            .map(|ins| Bound {
                at: ins.next_ip() as usize - 4,
                limit: ins.immediate32(),
            })
            .collect();
        let bound_sites: Vec<usize> = site_bounds.iter().map(|bound| bound.at).collect();
        let site_ends: Vec<usize> = code
            .iter()
            .filter(|ins| {
                (site..site + 0x20).contains(&(ins.ip() as usize))
                    && ins.mnemonic() == Mnemonic::Lea
                    && ins.is_ip_rel_memory_operand()
                    && ins.ip_rel_memory_address() as usize == table_end
            })
            .map(|ins| ins.ip() as usize)
            .collect();
        match table_use(&code, site, function == rows, !site_ends.is_empty(), &bound_sites) {
            TableUse::Rows | TableUse::End => {}
            TableUse::LogOut(LogOut::Index(test)) => last_section_tests.push(test),
            TableUse::LogOut(LogOut::Offset(test)) if bound_sites.contains(&test) => {}
            TableUse::LogOut(LogOut::Offset(test)) => {
                return Err(format!(
                    "settings gear menu Log Out test at {test:#x} is not a loop bound"
                ));
            }
            TableUse::Unmoved(LogOut::Index(test) | LogOut::Offset(test)) => {
                return Err(format!(
                    "settings section table read at {site:#x} has a Log Out test at {test:#x} the loader does not move"
                ));
            }
            TableUse::Unknown => {
                native.push((site, function));
                continue;
            }
        }
        moved.insert(function);
        table_reads.push(TableRead {
            start: site,
            ends: site_ends,
        });
        bounds.extend(site_bounds);
    }
    let native_starts = native_starts(native, &moved)?;
    let rows_code: Vec<_> = decode(image, rows, rows_end - rows)?.into_iter().collect();
    let row_tests = row_last_section_tests(&rows_code);
    let [row_test] = row_tests[..] else {
        return Err(format!(
            "settings row builder has {} last section tests, not one",
            row_tests.len()
        ));
    };
    last_section_tests.push(row_test);
    last_section_tests.sort_unstable();
    bounds.sort_unstable();
    bounds.dedup();
    if !bounds.iter().any(|bound| (rows..rows_end).contains(&bound.at)) {
        return Err("settings row loop bound missing".to_owned());
    }

    let mut callees = direct_calls(image, rows, rows_end - rows, false)?;
    callees.sort_unstable();
    callees.dedup();
    let labels: Vec<_> = callees.iter().copied().filter(|&function| {
        let head: Vec<_> = decode(image, function, 0x20).map(|code| code.into_iter().take(4).collect()).unwrap_or_default();
        matches!(&head[..], [push, sub, mov, movzx]
            if push.mnemonic() == Mnemonic::Push
                && sub.mnemonic() == Mnemonic::Sub && sub.op0_register() == Register::RSP
                && mov.mnemonic() == Mnemonic::Mov && mov.op0_register() == push.op0_register() && mov.op1_register() == args[0]
                && movzx.mnemonic() == Mnemonic::Movzx && movzx.op1_register() == bytes[1])
    }).collect();
    let [label] = labels[..] else {
        return Err(format!("settings row label not unique ({} matches)", labels.len()));
    };
    // Every label arm jumps to the shared constructor call.
    let tail = decode(image, label, 0x80)?
        .into_iter()
        .find(|ins| ins.mnemonic() == Mnemonic::Jmp && ins.op0_kind() == OpKind::NearBranch64)
        .ok_or("settings row label arms missing")?
        .near_branch_target() as usize;
    let code: Vec<_> = decode(image, tail, 0x10)?.into_iter().take(2).collect();
    let label_ctor = match &code[..] {
        [mov, call] if mov.mnemonic() == Mnemonic::Mov && mov.op0_register() == args[0] => call_target(image, call),
        _ => None,
    }
    .ok_or("settings row label constructor missing")?;

    let normalizers: Vec<_> = callees
        .iter()
        .copied()
        .filter(|&function| {
            let body: Vec<_> = decode(image, function, 0x20)
                .map(|code| {
                    code.into_iter()
                        .take_while(|ins| ins.mnemonic() != Mnemonic::Ret)
                        .collect()
                })
                .unwrap_or_default();
            body.len() <= 8
                && body.iter().any(|ins| {
                    ins.mnemonic() == Mnemonic::And && ins.op1_kind() == OpKind::Immediate8 && ins.immediate8() == 0x1c
                })
                && body.iter().any(|ins| {
                    ins.mnemonic() == Mnemonic::Cmp && ins.op1_kind() == OpKind::Immediate8 && ins.immediate8() == 4
                })
                && body.iter().any(|ins| ins.mnemonic() == Mnemonic::Cmovne)
        })
        .collect();
    let [normalize] = normalizers[..] else {
        return Err(format!(
            "settings page normalizer not unique ({} matches)",
            normalizers.len()
        ));
    };

    // and arg,0x1c; cmp arg,4; setne al; neg al; or al,1; ret: the parent page lookup.
    let mut parents = Vec::new();
    for tail in image
        .find_code(&[0x0F, 0x95, 0xC0, 0xF6, 0xD8, 0x0C, 0x01, 0xC3])
        .ok_or("executable code range missing")?
    {
        parents.extend((6..=10).map(|len| tail - len).filter(|&start| {
            let code: Vec<_> = decode(image, start, tail - start).map(|code| code.into_iter().collect()).unwrap_or_default();
            matches!(&code[..], [and, cmp]
                if and.mnemonic() == Mnemonic::And && and.op0_register() == bytes[0] && and.op1_kind() == OpKind::Immediate8 && and.immediate8() == 0x1c
                    && cmp.mnemonic() == Mnemonic::Cmp && cmp.op0_register() == bytes[0] && cmp.op1_kind() == OpKind::Immediate8 && cmp.immediate8() == 4)
        }));
    }
    let [parent] = parents[..] else {
        return Err(format!(
            "settings parent page lookup not unique ({} matches)",
            parents.len()
        ));
    };

    let mut page_names = page_names(image)?;
    page_names.sort_unstable();
    page_names.dedup();
    let [(page_name, write_str)] = page_names[..] else {
        return Err(format!("settings page name not unique ({} matches)", page_names.len()));
    };

    // The row builder, or a getter it calls, reads a u16 icon id indexed by page.
    let mut icon_tables = Vec::new();
    for (start, len) in std::iter::once((row_loop, 0x2000)).chain(callees.iter().map(|&function| (function, 0x20))) {
        let Ok(code) = decode(image, start, len) else { continue };
        let code: Vec<_> = code
            .into_iter()
            .take_while(|ins| len == 0x2000 || ins.mnemonic() != Mnemonic::Ret)
            .collect();
        icon_tables.extend(code.windows(2).filter_map(|pair| {
            let [lea, load] = pair else { return None };
            (lea.mnemonic() == Mnemonic::Lea
                && lea.is_ip_rel_memory_operand()
                && matches!(load.mnemonic(), Mnemonic::Movzx | Mnemonic::Mov)
                && load.memory_size() == MemorySize::UInt16
                && load.memory_base() == lea.op0_register()
                && load.memory_index_scale() == 2)
                .then(|| lea.ip_rel_memory_address() as usize)
        }));
    }
    icon_tables.sort_unstable();
    icon_tables.dedup();
    let [icon_table] = icon_tables[..] else {
        return Err(format!(
            "settings icon table not unique ({} matches)",
            icon_tables.len()
        ));
    };
    let icon_sites = image.lea_refs(icon_table);

    let first = icons.first().ok_or("no native icons requested")?;
    let names = icon_names(image, first)?;
    let icons = icons
        .iter()
        .map(|&path| {
            names
                .iter()
                .find(|(name, _)| name == path)
                .map(|&(_, id)| id)
                .ok_or_else(|| format!("native icon {path} not found"))
        })
        .collect::<Result<_, _>>()?;

    Ok(Sidebar {
        render,
        view,
        nav,
        page_at,
        label,
        label_ctor,
        normalize,
        parent,
        page_name,
        write_str,
        table,
        table_end,
        entry: ENTRY,
        table_reads,
        native_starts,
        bounds,
        last_section: SECTIONS as u8 - 1,
        last_native_page,
        last_section_tests,
        icon_table,
        icon_sites,
        icon_offset_sites: Vec::new(),
        icons,
    })
}

fn sidebar_arm64(image: &Image, render: usize, page_at: usize, nav: usize, icons: &[&str]) -> Result<Sidebar, String> {
    let code = image.code().ok_or("executable code range missing")?;
    let code_bytes = code.read(code.base, code.size).ok_or("code outside image")?;
    let is_section = |entry: usize| {
        let word = |i: usize| {
            image
                .read(entry + i * 8, 8)
                .and_then(|bytes| bytes.try_into().ok())
                .map(usize::from_le_bytes)
        };
        let text = |i: usize| {
            word(i)
                .zip(word(i + 1).filter(|len| (1..0x100).contains(len)))
                .and_then(|(ptr, len)| image.read(ptr, len))
                .is_some_and(|text| text.iter().all(|byte| (0x20..0x7f).contains(byte)))
        };
        word(0).is_some_and(|flag| flag <= 1) && text(1) && text(3)
    };

    let find_row_tests = |start: usize, end: usize| -> Result<Vec<usize>, String> {
        let code = decode_arm64(image, start, end - start)?;
        Ok(code
            .iter()
            .enumerate()
            .filter_map(|(at, &(pc, ins))| {
                let Ins::Add {
                    rd: 31,
                    imm,
                    flags: true,
                    ..
                } = ins
                else {
                    return None;
                };
                if (-imm) as usize != SECTIONS - 1 {
                    return None;
                }
                let divider = code[at + 1..].windows(2).take(4).any(|pair| {
                    matches!(
                        pair,
                        [(_, Ins::Mov { rd, imm: 7 }), (_, Ins::Store {
                            rt,
                            size: 4,
                            simd: false,
                            ..
                        })] if rd == rt
                    )
                });
                divider.then_some(pc)
            })
            .collect())
    };

    // Collect every valid 6-entry section table copy referenced by code (macOS CGUs may emit >1 copy).
    let mut tables = Vec::new();
    let mut loops = Vec::new();
    for id in image.find(b"USER_SETTINGS_USER_SECTION") {
        for slot in image.find(&id.to_le_bytes()) {
            let tbl = slot - 8;
            let count = (0..=SECTIONS).take_while(|&i| is_section(tbl + i * ENTRY)).count();
            if count != SECTIONS {
                continue;
            }
            let refs = image.lea_refs(tbl);
            if refs.is_empty() {
                continue;
            }
            tables.push(tbl);
            for site in refs {
                let Some((start, end)) = image.function_bounds(site) else {
                    continue;
                };
                if loops.iter().any(|&(t, function, _)| t == tbl && function == start) {
                    continue;
                }
                if !find_row_tests(start, end)?.is_empty() {
                    loops.push((tbl, start, site));
                }
            }
        }
    }
    tables.sort_unstable();
    tables.dedup();
    let [(table, rows, _row_loop)] = loops[..] else {
        return Err(format!("settings section table not unique ({} matches)", loops.len()));
    };
    let table_end = table + SECTIONS * ENTRY;
    let word = |at: usize| {
        image
            .read(at, 8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(usize::from_le_bytes)
    };
    let mut last_native_page = 0;
    for section in (table..table_end).step_by(ENTRY) {
        let pages = word(section + 0x30)
            .zip(word(section + 0x38).filter(|count| (1..0x100).contains(count)))
            .and_then(|(pages, count)| image.read(pages, count))
            .ok_or_else(|| format!("settings section at {section:#x} has no readable page list"))?;
        last_native_page = pages.iter().copied().fold(last_native_page, u8::max);
    }

    let (rows, rows_end) = image
        .function_bounds(rows)
        .ok_or("settings row builder outside a function")?;
    let (mut table_starts, mut native_starts) = (Vec::new(), Vec::new());
    let mut bounds = Vec::new();
    let mut last_section_tests = Vec::new();

    for tbl in tables {
        for site in image.lea_refs(tbl) {
            let (function, function_end) = image
                .function_bounds(site)
                .ok_or("settings table loader outside a function")?;
            let pre_start = site.saturating_sub(0x20).max(function);
            let window = decode_arm64(image, pre_start, (site + 0x140).min(function_end) - pre_start)?;
            let after_site: Vec<_> = window.iter().copied().filter(|&(pc, _)| pc >= site).collect();

            if function == rows {
                // Row builder loop bound: `cmp xReg, #(SECTIONS + 1) * ENTRY` (`0x1c0`) right before `site`.
                for &(pc, ins) in &window {
                    if pc + 0x20 >= site
                        && pc < site + 0x60
                        && let Ins::Add {
                            rd: 31,
                            imm,
                            flags: true,
                            ..
                        } = ins
                    {
                        let val = (-imm) as usize;
                        if ((SECTIONS - 1) * ENTRY..=(SECTIONS + 1) * ENTRY).contains(&val) && val.is_multiple_of(8) {
                            bounds.push(Bound {
                                at: pc,
                                limit: val as u32,
                            });
                        }
                    }
                }
                table_starts.push(site);
                continue;
            }

            let mut matched = false;

            // End-offset pattern: `adrp xDst; add xDst, xDst, #off; add xEnd, xDst, #0x180`.
            if let [
                (_, Ins::Adrp { rd, .. }),
                (
                    _,
                    Ins::Add {
                        rd: base,
                        rn,
                        flags: false,
                        ..
                    },
                ),
                (
                    end_pc,
                    Ins::Add {
                        rn: end_rn,
                        imm,
                        flags: false,
                        ..
                    },
                ),
                ..,
            ] = after_site.as_slice()
                && *rn == *rd
                && *end_rn == *base
                && *imm as usize == SECTIONS * ENTRY
            {
                bounds.push(Bound {
                    at: *end_pc,
                    limit: (SECTIONS * ENTRY) as u32,
                });
                matched = true;
            }

            // Countdown pattern: `mov wCnt, #0x180` + `mov wFF, #0xff` + `sub[s] xCnt, xCnt, #0x40`.
            let countdown = after_site.iter().find_map(|&(pc, ins)| match ins {
                Ins::Mov { rd, imm } if imm as usize == SECTIONS * ENTRY => Some((pc, rd)),
                _ => None,
            });
            if let Some((cnt_pc, cnt_reg)) = countdown {
                let has_ff = after_site
                    .iter()
                    .any(|&(_, ins)| matches!(ins, Ins::Mov { imm: 0xff, .. }));
                let has_step = after_site.iter().any(|&(_, ins)| {
                    matches!(
                        ins,
                        Ins::Add {
                            rd,
                            rn,
                            imm,
                            flags: _
                        } if rd == cnt_reg && rn == cnt_reg && (-imm) as usize == ENTRY
                    )
                });
                if has_ff && has_step {
                    bounds.push(Bound {
                        at: cnt_pc,
                        limit: (SECTIONS * ENTRY) as u32,
                    });
                    matched = true;
                }
            }

            if !matched
                && let Some(cmp_pc) = after_site.windows(2).find_map(|w| {
                    let [
                        (
                            _,
                            Ins::Add {
                                rd,
                                rn,
                                imm: step,
                                flags: false,
                            },
                        ),
                        (
                            cmp_pc,
                            Ins::Add {
                                rd: 31,
                                rn: crn,
                                imm: limit,
                                flags: true,
                            },
                        ),
                    ] = w
                    else {
                        return None;
                    };
                    (*rd == *rn && *crn == *rd && *step as usize == ENTRY && (-*limit) as usize == SECTIONS * ENTRY)
                        .then_some(*cmp_pc)
                })
            {
                bounds.push(Bound {
                    at: cmp_pc,
                    limit: (SECTIONS * ENTRY) as u32,
                });
                matched = true;
            }

            if matched {
                table_starts.push(site);
            } else {
                native_starts.push(site);
            }
        }
    }

    // Row builder last-section test before divider: `cmp xReg, #5` followed by `mov wTmp, #7; str wTmp, [sp, ...]`.
    let row_tests = find_row_tests(rows, rows_end)?;
    let [row_test] = row_tests[..] else {
        return Err(format!(
            "settings row builder last section test not unique ({} matches)",
            row_tests.len()
        ));
    };
    last_section_tests.push(row_test);
    last_section_tests.sort_unstable();
    bounds.sort_unstable();
    bounds.dedup();
    if !bounds.iter().any(|bound| (rows..rows_end).contains(&bound.at)) {
        return Err("settings row loop bound missing".to_owned());
    }

    let mut callees = direct_calls(image, rows, rows_end - rows, false)?;
    callees.sort_unstable();
    callees.dedup();

    // Label function: jump table dispatching on `and xN, x0, #0xff` followed by `ldrh` + `br`.
    let labels: Vec<_> = callees
        .iter()
        .copied()
        .filter(|&function| {
            let Ok(head) = decode_arm64(image, function, 0x30) else {
                return false;
            };
            let has_mask = head
                .iter()
                .any(|&(_, ins)| matches!(ins, Ins::And { rn: 0, imm: 0xff, .. }));
            let has_ldrh = head.iter().any(|&(_, ins)| {
                matches!(
                    ins,
                    Ins::LoadIndexed {
                        size: 2,
                        simd: false,
                        ..
                    }
                )
            });
            let has_br = head.iter().any(|&(_, ins)| matches!(ins, Ins::Br(_)));
            has_mask && has_ldrh && has_br
        })
        .collect();
    let [label] = labels[..] else {
        return Err(format!("settings row label not unique ({} matches)", labels.len()));
    };
    let tail = decode_arm64(image, label, 0x80)?
        .into_iter()
        .find_map(|(_, ins)| match ins {
            Ins::B(target) => Some(target),
            _ => None,
        })
        .ok_or("settings row label arms missing")?;
    let label_ctor = decode_arm64(image, tail, 0x10)?
        .into_iter()
        .find_map(|(pc, ins)| match ins {
            Ins::Bl(target) => unwrap_arm64_call(image, pc, target),
            _ => None,
        })
        .ok_or("settings row label constructor missing")?;

    // Normalizer: `and wN, w0, #0x1c; cmp wN, #4; csinc w0, w0, wzr, ne; ret`.
    let mut normalizers: Vec<_> = callees
        .iter()
        .copied()
        .filter(|&function| {
            let Ok(body) = decode_arm64(image, function, 0x20) else {
                return false;
            };
            let body: Vec<_> = body
                .into_iter()
                .take_while(|&(_, ins)| !matches!(ins, Ins::Ret))
                .collect();
            body.len() <= 6
                && body
                    .iter()
                    .any(|&(_, ins)| matches!(ins, Ins::And { rn: 0, imm: 0x1c, .. }))
                && body.iter().any(|&(_, ins)| {
                    matches!(
                        ins,
                        Ins::Add {
                            rd: 31,
                            imm: -4,
                            flags: true,
                            ..
                        }
                    )
                })
                && body.iter().any(|&(_, ins)| matches!(ins, Ins::Csinc { rd: 0, .. }))
        })
        .collect();
    if normalizers.is_empty() {
        for (i, chunk) in code_bytes.as_chunks::<4>().0.iter().enumerate() {
            let word = u32::from_le_bytes(*chunk);
            let pc = code.base + i * 4;
            if let Ins::And { rd, rn: 0, imm: 0x1c } = arm64::decode(word, pc) {
                let Ok(tail) = decode_arm64(image, pc + 4, 12) else {
                    continue;
                };
                if matches!(
                    tail.as_slice(),
                    [(_, Ins::Add {
                        rd: 31,
                        rn,
                        imm: -4,
                        flags: true,
                    }), (_, Ins::Csinc { rd: 0, .. }), (_, Ins::Ret)] if *rn == rd
                ) {
                    normalizers.push(pc);
                }
            }
        }
    }
    let [normalize] = normalizers[..] else {
        return Err(format!(
            "settings page normalizer not unique ({} matches)",
            normalizers.len()
        ));
    };

    // Parent page lookup: `and wN, w0, #0x1c; cmp wN, #4; mov wN, #1; cneg w0, wN, ne; ret`.
    let mut parents = Vec::new();
    let words: Vec<u32> = code_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    for i in 0..words.len().saturating_sub(4) {
        let pc = code.base + i * 4;
        if let Ins::And {
            rd: tmp,
            rn: 0,
            imm: 0x1c,
        } = arm64::decode(words[i], pc)
            && matches!(
                arm64::decode(words[i + 1], pc + 4),
                Ins::Add {
                    rd: 31,
                    rn,
                    imm: -4,
                    flags: true
                } if rn == tmp
            )
            && matches!(arm64::decode(words[i + 2], pc + 8), Ins::Mov { imm: 1, .. })
            && matches!(arm64::decode(words[i + 3], pc + 12), Ins::Csneg { rd: 0, .. })
            && matches!(arm64::decode(words[i + 4], pc + 16), Ins::Ret)
        {
            parents.push(pc);
        }
    }
    let [parent] = parents[..] else {
        return Err(format!(
            "settings parent page lookup not unique ({} matches)",
            parents.len()
        ));
    };

    let mut page_names = page_names(image)?;
    page_names.sort_unstable();
    page_names.dedup();
    let [(page_name, write_str)] = page_names[..] else {
        return Err(format!("settings page name not unique ({} matches)", page_names.len()));
    };

    // The row builder, or a getter it calls: `adrp xB; add xB, xB, #off; ldrh wD, [xB, xIdx, lsl #1]`.
    let mut icon_tables = Vec::new();
    let getters = image.calls_in(rows, rows_end);
    for (start, len) in
        std::iter::once((rows, rows_end - rows)).chain(getters.iter().map(|&(_, getter)| (getter, 0x20)))
    {
        let Ok(mut code) = decode_arm64(image, start, len) else {
            continue;
        };
        if start != rows {
            code.truncate(code.iter().position(|(_, ins)| matches!(ins, Ins::Ret)).unwrap_or(0));
        }
        for triple in code.windows(3) {
            if let [
                (_, Ins::Adrp { rd, page }),
                (
                    _,
                    Ins::Add {
                        rd: base,
                        rn,
                        imm,
                        flags: false,
                    },
                ),
                (
                    _,
                    Ins::LoadIndexed {
                        rn: lrn,
                        size: 2,
                        simd: false,
                        ..
                    },
                ),
            ] = triple
                && rn == rd
                && lrn == base
                && *imm >= 0
            {
                icon_tables.push(page.wrapping_add(*imm as usize));
            }
        }
    }
    icon_tables.sort_unstable();
    icon_tables.dedup();
    let [icon_table] = icon_tables[..] else {
        return Err(format!(
            "settings icon table not unique ({} matches)",
            icon_tables.len()
        ));
    };
    let icon_sites = image.lea_refs(icon_table);

    // Gear menu may have a second icon table copy shifted by 1 entry (`ldurh wN, [xB, #-2]`).
    let mut icon_offset_sites = Vec::new();
    for site in image
        .find(b"settings-logout")
        .into_iter()
        .flat_map(|logout| image.lea_refs(logout))
    {
        if let Some((start, end)) = image.function_bounds(site)
            && let Ok(insns) = decode_arm64(image, start, end - start)
        {
            for quad in insns.windows(4) {
                if let [
                    (at, Ins::Adrp { rd, page }),
                    (
                        _,
                        Ins::Add {
                            rd: base,
                            rn,
                            imm,
                            flags: false,
                        },
                    ),
                    (
                        _,
                        Ins::AddReg {
                            rd: ptr,
                            rn: a,
                            sub: false,
                            flags: false,
                            ..
                        },
                    ),
                    (
                        _,
                        Ins::Load {
                            rn: lrn,
                            offset: -2,
                            size: 2,
                            mode: Addressing::Offset,
                            simd: false,
                            ..
                        },
                    ),
                ] = quad
                    && rn == rd
                    && a == base
                    && lrn == ptr
                    && *imm >= 0
                {
                    let tbl2 = page.wrapping_add(*imm as usize);
                    // Verify entries 1..12 match our native icon table.
                    if let (Some(a_bytes), Some(b_bytes)) = (image.read(icon_table + 2, 22), image.read(tbl2, 22))
                        && a_bytes == b_bytes
                    {
                        icon_offset_sites.push(*at);
                    }
                }
            }
        }
    }
    icon_offset_sites.sort_unstable();
    icon_offset_sites.dedup();

    let first = icons.first().ok_or("no native icons requested")?;
    let names = icon_names(image, first)?;
    let icons = icons
        .iter()
        .map(|&path| {
            names
                .iter()
                .find(|(name, _)| name == path)
                .map(|&(_, id)| id)
                .ok_or_else(|| format!("native icon {path} not found"))
        })
        .collect::<Result<_, _>>()?;

    let table_reads = table_starts
        .into_iter()
        .map(|start| TableRead {
            start,
            ends: Vec::new(),
        })
        .collect();

    Ok(Sidebar {
        render,
        view: SectionView::Argument,
        nav,
        page_at,
        label,
        label_ctor,
        normalize,
        parent,
        page_name,
        write_str,
        table,
        table_end,
        entry: ENTRY,
        table_reads,
        native_starts,
        bounds,
        last_section: (SECTIONS - 1) as u8,
        last_native_page,
        last_section_tests,
        icon_table,
        icon_sites,
        icon_offset_sites,
        icons,
    })
}

// Every IconName path with its id, from the catalog holding first.
pub fn icon_names(image: &Image, first: &str) -> Result<Vec<(String, u16)>, String> {
    // IconName records are 0x50 bytes; the packed asset catalog uses a different index.
    let path = |record: usize| {
        let descriptor = usize::from_le_bytes(image.read(record + 0x10, 8)?.try_into().ok()?);
        let slice = image.read(descriptor.wrapping_add(0x18), 16)?;
        let path = image.read(
            usize::from_le_bytes(slice[..8].try_into().ok()?),
            usize::from_le_bytes(slice[8..].try_into().ok()?),
        )?;
        (path.starts_with(b"icons/") && path.ends_with(b".svg")).then_some(path)
    };
    let first = first.as_bytes();
    let mut catalogs: Vec<usize> = image
        .find(first)
        .into_iter()
        .flat_map(|string| image.pointer_refs(string))
        .filter(|&slice| image.read(slice + 8, 8) == Some(&first.len().to_le_bytes()[..]))
        .flat_map(|slice| image.pointer_refs(slice - 0x18))
        .map(|slot| slot - 0x10)
        .filter(|&record| path(record) == Some(first))
        .map(|mut record| {
            while path(record - 0x50).is_some() {
                record -= 0x50;
            }
            record
        })
        .collect();
    catalogs.sort_unstable();
    catalogs.dedup();
    catalogs.retain(|&catalog| !image.lea_refs(catalog).is_empty());
    let [catalog] = catalogs[..] else {
        return Err(format!("native icon table not unique ({} matches)", catalogs.len()));
    };
    let name = |id: usize| Some(String::from_utf8_lossy(path(catalog + id * 0x50)?).into_owned());
    Ok((0..usize::from(u16::MAX))
        .map_while(|id| Some((name(id)?, id as u16)))
        .collect())
}

fn asset_loader_for(image: &Image, first_asset: &[u8], label: &str) -> Result<usize, String> {
    let (args, _) = abi(image);
    let mut loaders = Vec::new();
    for path in image.find(first_asset) {
        let mut record = Vec::from(path.to_le_bytes());
        record.extend(first_asset.len().to_le_bytes());
        record.extend(0usize.to_le_bytes());
        for record in image.find(&record) {
            for bundle in image.find(&record.to_le_bytes()) {
                // The loader passes the bundle as its lookup's second argument (on x86) or
                // first argument alongside x8 sret (on arm64, distinguishing load from list).
                for site in image.lea_refs(bundle) {
                    if image.arm64 {
                        let window = decode_arm64(image, site, 0x20)?;
                        let loads_x0 = matches!(window.first(), Some((_, Ins::Adrp { rd: 0, .. })));
                        let sets_sret = window
                            .iter()
                            .take_while(|&&(_, ins)| !matches!(ins, Ins::Bl(_)))
                            .any(|&(_, ins)| matches!(ins, Ins::MovReg { rd: 8, .. } | Ins::Add { rd: 8, .. }));
                        if loads_x0 && sets_sret {
                            loaders.extend(image.function_start(site));
                        }
                    } else if decode(image, site, 7)?.decode().op0_register() == args[1] {
                        loaders.extend(image.function_start(site));
                    }
                }
            }
        }
    }
    loaders.sort_unstable();
    loaders.dedup();
    match loaders[..] {
        [loader] => Ok(loader),
        _ => Err(format!("{label} asset loader not unique ({} matches)", loaders.len())),
    }
}

pub fn asset_loader(image: &Image) -> Result<usize, String> {
    asset_loader_for(image, b"features_ui/active-developer.svg", "native artwork")
}

pub fn mana_asset_loader(image: &Image) -> Result<usize, String> {
    asset_loader_for(image, b"lottie/OrbsEarnSpend.json", "mana")
}

fn callback_allocator(image: &Image, on_change: usize) -> Result<usize, String> {
    // Each `__rust_alloc(size, align)` call follows a call to an empty shim. Older builds reach it through an
    // `(align, size)` wrapper.
    let empty = |function: usize| {
        if image.arm64 {
            decode_arm64(image, function, 4).is_ok_and(|code| matches!(code[..], [(_, Ins::Ret)]))
        } else {
            decode(image, unframed_entry(image, function), 1)
                .is_ok_and(|mut code| code.decode().mnemonic() == Mnemonic::Ret)
        }
    };
    let mut calls = direct_calls(image, on_change, 0x80, true)?;
    if image.arm64
        && image.read(image.base, 4) == Some(b"\x7fELF")
        && let [prefix, candidate, ..] = calls[..]
        && !empty(prefix)
        && !empty(candidate)
        && direct_calls(image, prefix, 0x60, true)?.is_empty()
        && let Some(wrapper) = flow::walk_outlined(
            image,
            Returns::InRegister,
            on_change,
            on_change + 0x80,
            |insn, state| {
                if let Op::Call(Target::Direct(target)) = insn.op
                    && state.argument(0) == Value::Constant(8)
                    && let Value::Constant(size) = state.argument(1)
                    && size >= 16
                    && size.is_multiple_of(8)
                {
                    return ControlFlow::Break(target);
                }
                ControlFlow::Continue(())
            },
        )
        && candidate == wrapper
    {
        calls.remove(0);
    }
    if !calls.first().is_some_and(|&shim| empty(shim)) {
        let wrapper = *calls.first().ok_or("GPUI callback allocator missing")?;
        calls = direct_calls(image, wrapper, 0x60, true)?;
    }
    let [shim, allocate, ..] = calls[..] else {
        return Err("GPUI callback allocator missing".to_owned());
    };
    if !empty(shim) {
        return Err("GPUI callback allocator shim missing".to_owned());
    }
    Ok(allocate)
}

pub fn builders(image: &Image, basics: &Basics, switch: usize, button: usize, svg: usize) -> Result<Builders, String> {
    let switches = direct_calls(image, anchor(image, b"a11y-image-descriptions")?, 0x300, false)?;
    let into = switches.iter().position(|&call| {
        direct_calls(image, call, 0x60, true).is_ok_and(|calls| calls.first() == Some(&basics.div_new))
    });
    let (Some(switch_new), Some(into)) = (switches.first(), into.filter(|&into| into > 1)) else {
        return Err("Image descriptions switch builders missing".to_owned());
    };
    let (on_change, switch_into_div) = (&switches[into - 1], &switches[into]);
    let (switch_change, switch_size) = callback_layout(image, *on_change)?;
    if switch_size > switch {
        return Err("Image descriptions switch layout changed".to_owned());
    }
    let allocate = callback_allocator(image, *on_change)?;

    let buttons = direct_calls(image, basics.sign_in, 0x1b0, false)?;
    let [button_new, after @ ..] = buttons.as_slice() else {
        return Err("Updates sign-in button builders missing".to_owned());
    };
    let (button_click, button_size) = after
        .iter()
        .take(2)
        .find_map(|&on_click| callback_layout(image, on_click).ok())
        .ok_or("Updates sign-in button click setter missing")?;
    if button_size > button {
        return Err("Updates sign-in button exceeds its buffer".to_owned());
    }
    // The variant store may go through a frame register, so follow stack offsets from the function start.
    let start = image
        .function_start(basics.sign_in)
        .ok_or("Updates sign-in has no unwind info")?;
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("Updates sign-in button variant"))?;
    let mut buffer = Value::Unknown;
    let end = basics.sign_in + 0x50;
    let button_variant = flow::walk_outlined(image, Returns::InRegister, start, end, |insn, state| {
        if (basics.sign_in..end).contains(&insn.at)
            && buffer == Value::Unknown
            && callee(image, insn) == Some(*button_new)
        {
            buffer = state.value(flow::output_register(abi));
        }
        if let Op::Store {
            src,
            pair: None,
            mem,
            size: 1,
        } = insn.op
            && state.operand(src) == Value::Constant(0)
            && let Some(variant) = super::offset_into(state.address(mem, 0), buffer, *button_new)
            && let Ok(variant) = usize::try_from(variant)
        {
            return ControlFlow::Break(variant);
        }
        ControlFlow::Continue(())
    })
    .ok_or("Updates sign-in button variant missing")?;
    if button_variant >= button_size {
        return Err("Updates sign-in button variant outside its buffer".to_owned());
    }
    Ok(Builders {
        allocate,
        switch_new: *switch_new,
        switch_change,
        switch_size,
        switch_into_div: *switch_into_div,
        button_new: *button_new,
        button_click,
        button_size,
        button_variant,
        layout: Layout::resolve(image)?,
        svg: SvgBuilders::resolve(image, svg),
        raster: Raster::resolve(image, svg),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Id, Offset, Pins, Size};

    const SIDEBAR_ICONS: [&str; 3] = ["icons/Settings.svg", "icons/Clock.svg", "icons/QrCode.svg"];

    const STATE: Range<usize> = 0..0x160;
    const RAX_OR_X0: Base = Base {
        x86: Register::RAX,
        arm64: 0,
    };

    fn read_x86(code: &[u8], len: usize, size: usize) -> (usize, Result<usize, FieldRefusal>) {
        let image = Image::new(code.as_ptr() as usize, code.len());
        (image.base, field_load(&image, image.base, len, RAX_OR_X0, size, STATE))
    }

    fn read_arm64(words: &[u32], len: usize, size: usize) -> (usize, Result<usize, FieldRefusal>) {
        let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let mut image = Image::new(code.as_ptr() as usize, code.len());
        image.arm64 = true;
        (image.base, field_load(&image, image.base, len, RAX_OR_X0, size, STATE))
    }

    // ASM: mov al, [rax+0x158]
    const X86_LOAD: [u8; 6] = [0x8a, 0x80, 0x58, 0x01, 0x00, 0x00];
    // ASM: ldrb w8, [x0, #0x158]
    const ARM64_LOAD: u32 = 0x3945_6008;

    #[test]
    fn x86_field_load_takes_the_one_plain_load_through_the_base() {
        assert_eq!(read_x86(&X86_LOAD, X86_LOAD.len(), 1).1, Ok(0x158));
    }

    #[test]
    fn x86_field_load_refuses_each_cause_by_name() {
        // ASM: nop
        let (base, found) = read_x86(&[0x90], 1, 1);
        assert_eq!(found, Err(FieldRefusal::NoRead { start: base }));
        // ASM: mov cl, [rax+0x40], then mov al, [rax+0x158]
        let code = [0x8a, 0x48, 0x40, 0x8a, 0x80, 0x58, 0x01, 0x00, 0x00];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(found, Err(FieldRefusal::SeveralReads { start: base, reads: 2 }));
        // ASM: mov eax, [rax+0x158]
        let code = [0x8b, 0x80, 0x58, 0x01, 0x00, 0x00];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(
            found,
            Err(FieldRefusal::Width {
                at: base,
                loaded: 4,
                expected: 1
            })
        );
        // ASM: mov al, [rax+0x2000]
        let code = [0x8a, 0x80, 0x00, 0x20, 0x00, 0x00];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(
            found,
            Err(FieldRefusal::OutsideFields {
                at: base,
                offset: 0x2000,
                fields: STATE
            })
        );
        // ASM: mov rcx, [rax+0x15c]
        let code = [0x48, 0x8b, 0x88, 0x5c, 0x01, 0x00, 0x00];
        let (base, found) = read_x86(&code, code.len(), 8);
        assert_eq!(
            found,
            Err(FieldRefusal::Misaligned {
                at: base,
                offset: 0x15c,
                size: 8
            })
        );
        // ASM: cmp byte [rax+0x40], 0
        let code = [0x80, 0x78, 0x40, 0x00];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(found, Err(FieldRefusal::NotALoad { at: base }));
        let (base, found) = read_x86(&X86_LOAD, 0x1000, 1);
        assert_eq!(found, Err(FieldRefusal::OutsideImage { start: base }));
    }

    #[test]
    fn x86_field_load_stops_at_a_call_a_branch_an_overwritten_base_and_the_window_end() {
        for stop in [
            // ASM: call +0
            &[0xe8, 0x00, 0x00, 0x00, 0x00][..],
            // ASM: jmp short +0
            &[0xeb, 0x00][..],
            // ASM: mov rax, rcx
            &[0x48, 0x89, 0xc8][..],
        ] {
            let code = [stop, &X86_LOAD[..]].concat();
            let (base, found) = read_x86(&code, code.len(), 1);
            assert_eq!(found, Err(FieldRefusal::NoRead { start: base }), "{stop:02x?}");
        }
        let code = [&[0x90][..], &X86_LOAD[..]].concat();
        let (base, found) = read_x86(&code, 1, 1);
        assert_eq!(found, Err(FieldRefusal::NoRead { start: base }));
    }

    #[test]
    fn x86_field_load_follows_copies_of_the_base_and_counts_their_reads() {
        // ASM: mov rbx, rax, then xor eax, eax, then mov al, [rbx+0x158]
        let code = [0x48, 0x89, 0xc3, 0x31, 0xc0, 0x8a, 0x83, 0x58, 0x01, 0x00, 0x00];
        assert_eq!(read_x86(&code, code.len(), 1).1, Ok(0x158));
        // ASM: mov cl, [rax+0x40], then mov rbx, rax, then mov al, [rbx+0x158]
        let code = [0x8a, 0x48, 0x40, 0x48, 0x89, 0xc3, 0x8a, 0x83, 0x58, 0x01, 0x00, 0x00];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(found, Err(FieldRefusal::SeveralReads { start: base, reads: 2 }));
        // ASM: cmp byte [rax+0x40], 0, then mov al, [rax+0x158]
        let code = [&[0x80, 0x78, 0x40, 0x00][..], &X86_LOAD[..]].concat();
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(found, Err(FieldRefusal::SeveralReads { start: base, reads: 2 }));
    }

    #[test]
    fn x86_field_load_refuses_a_base_that_escapes_the_scan() {
        // ASM: lea rbx, [rax+0x150], then mov cl, [rax+0x40], then mov dl, [rbx+8]
        let code = [
            0x48, 0x8d, 0x98, 0x50, 0x01, 0x00, 0x00, 0x8a, 0x48, 0x40, 0x8a, 0x53, 0x08,
        ];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(found, Err(FieldRefusal::Escape { at: base }));
        // ASM: mov ebx, eax, test rax, rax and push rax, each before mov al, [rax+0x158]
        for escape in [&[0x89, 0xc3][..], &[0x48, 0x85, 0xc0][..], &[0x50][..]] {
            let code = [escape, &X86_LOAD[..]].concat();
            let (base, found) = read_x86(&code, code.len(), 1);
            assert_eq!(found, Err(FieldRefusal::Escape { at: base }), "{escape:02x?}");
        }
        // ASM: mov cl, [rax+0x40], then lea rbx, [rax+0x150]
        let code = [0x8a, 0x48, 0x40, 0x48, 0x8d, 0x98, 0x50, 0x01, 0x00, 0x00];
        let (base, found) = read_x86(&code, code.len(), 1);
        assert_eq!(found, Err(FieldRefusal::Escape { at: base + 3 }));
    }

    #[test]
    fn arm64_field_load_refuses_a_base_that_escapes_the_scan() {
        // ASM: add x8, x0, #0x150, then ldrb w9, [x0, #0x40], then ldrb w10, [x8, #8]
        let (base, found) = read_arm64(&[0x9105_4008, 0x3941_0009, 0x3940_210a], 12, 1);
        assert_eq!(found, Err(FieldRefusal::Escape { at: base }));
        // ASM: mov w19, w0, str x0, [sp, #8] and ldrb w8, [x1, x0], each before ldrb w8, [x19, #0x158]
        for escape in [0x2a00_03f3, 0xf900_07e0, 0x3860_6828] {
            let (base, found) = read_arm64(&[escape, 0x3945_6268], 8, 1);
            assert_eq!(found, Err(FieldRefusal::Escape { at: base }), "{escape:#x}");
        }
        // ASM: ldrb w9, [x0, #0x40], then add x8, x0, #0x150
        let (base, found) = read_arm64(&[0x3941_0009, 0x9105_4008], 8, 1);
        assert_eq!(found, Err(FieldRefusal::Escape { at: base + 4 }));
    }

    #[test]
    fn arm64_field_load_takes_the_one_plain_load_through_the_base() {
        assert_eq!(read_arm64(&[ARM64_LOAD], 4, 1).1, Ok(0x158));
    }

    #[test]
    fn arm64_field_load_refuses_each_cause_by_name() {
        let (base, found) = read_arm64(&[arm64::NOP], 4, 1);
        assert_eq!(found, Err(FieldRefusal::NoRead { start: base }));
        // ASM: ldrb w9, [x0, #0x40], then ldrb w8, [x0, #0x158]
        let (base, found) = read_arm64(&[0x3941_0009, ARM64_LOAD], 8, 1);
        assert_eq!(found, Err(FieldRefusal::SeveralReads { start: base, reads: 2 }));
        // ASM: ldr x8, [x0, #0x158]
        let (base, found) = read_arm64(&[0xf940_ac08], 4, 1);
        assert_eq!(
            found,
            Err(FieldRefusal::Width {
                at: base,
                loaded: 8,
                expected: 1
            })
        );
        // ASM: ldrb w8, [x0, #0xfff]
        let (base, found) = read_arm64(&[0x397f_fc08], 4, 1);
        assert_eq!(
            found,
            Err(FieldRefusal::OutsideFields {
                at: base,
                offset: 0xfff,
                fields: STATE
            })
        );
        // ASM: ldur x8, [x0, #0x5c]
        let (base, found) = read_arm64(&[0xf845_c008], 4, 8);
        assert_eq!(
            found,
            Err(FieldRefusal::Misaligned {
                at: base,
                offset: 0x5c,
                size: 8
            })
        );
        // ASM: ldp x8, x9, [x0, #0x40], ldrb w8, [x0, x1] and ldar w8, [x0]
        for other in [0xa944_2408, 0x3861_6808, 0x88df_fc08] {
            let (base, found) = read_arm64(&[other], 4, 1);
            assert_eq!(found, Err(FieldRefusal::NotALoad { at: base }), "{other:#x}");
        }
        let (base, found) = read_arm64(&[ARM64_LOAD], 0x1000, 1);
        assert_eq!(found, Err(FieldRefusal::OutsideImage { start: base }));
    }

    #[test]
    fn arm64_field_load_stops_at_a_call_a_branch_an_overwritten_base_and_the_window_end() {
        // ASM: bl +0, b +0 and mov x0, x1
        for stop in [0x9400_0000, 0x1400_0000, 0xaa01_03e0] {
            let (base, found) = read_arm64(&[stop, ARM64_LOAD], 8, 1);
            assert_eq!(found, Err(FieldRefusal::NoRead { start: base }), "{stop:#x}");
        }
        let (base, found) = read_arm64(&[arm64::NOP, ARM64_LOAD], 4, 1);
        assert_eq!(found, Err(FieldRefusal::NoRead { start: base }));
    }

    #[test]
    fn arm64_field_load_follows_copies_of_the_base_and_counts_their_reads() {
        // ASM: mov x19, x0, then mov x0, x1, then ldrb w8, [x19, #0x158]
        assert_eq!(read_arm64(&[0xaa00_03f3, 0xaa01_03e0, 0x3945_6268], 12, 1).1, Ok(0x158));
        // ASM: ldrb w9, [x0, #0x40], then mov x19, x0, then mov x0, x1, then ldrb w8, [x19, #0x158]
        let (base, found) = read_arm64(&[0x3941_0009, 0xaa00_03f3, 0xaa01_03e0, 0x3945_6268], 16, 1);
        assert_eq!(found, Err(FieldRefusal::SeveralReads { start: base, reads: 2 }));
        // ASM: ldp x8, x9, [x0, #0x40], then ldrb w8, [x0, #0x158]
        let (base, found) = read_arm64(&[0xa944_2408, ARM64_LOAD], 8, 1);
        assert_eq!(found, Err(FieldRefusal::SeveralReads { start: base, reads: 2 }));
    }

    fn decoded(ip: u64, bytes: &[u8]) -> Vec<Instruction> {
        Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE)
            .into_iter()
            .collect()
    }

    // ASM: the Windows gear menu loop from its table lea to the back edge, `cmp r12, 0x180` at +0x11,
    // `cmp rdi, 5` at +0x4e, `add r12, 0x40` and `inc rdi` before the jmp.
    const WINDOWS_GEAR_MENU: [u8; 313] = [
        0x4c, 0x8d, 0x2d, 0xbf, 0x9b, 0x86, 0x13, 0x48, 0x8d, 0x5d, 0x58, 0x4c, 0x8d, 0x75, 0x18, 0x31, 0xff, 0x49,
        0x81, 0xfc, 0x80, 0x01, 0x00, 0x00, 0x0f, 0x84, 0x1b, 0x01, 0x00, 0x00, 0x4b, 0x8b, 0x44, 0x2c, 0x30, 0x4b,
        0x8b, 0x4c, 0x2c, 0x38, 0x48, 0x01, 0xc1, 0x48, 0x89, 0x45, 0x18, 0x48, 0x89, 0x4d, 0x20, 0x48, 0x8d, 0x85,
        0x98, 0x00, 0x00, 0x00, 0x48, 0x89, 0x45, 0x28, 0x48, 0x89, 0xd9, 0x4c, 0x89, 0xf2, 0xe8, 0xfe, 0x6a, 0x00,
        0x00, 0x90, 0x48, 0x8b, 0x75, 0x68, 0x48, 0x83, 0xff, 0x05, 0x75, 0x25, 0x48, 0x3b, 0x75, 0x58, 0x75, 0x10,
        0xc6, 0x85, 0xaf, 0x00, 0x00, 0x00, 0x01, 0x48, 0x89, 0xd9, 0xe8, 0xc5, 0x05, 0xf8, 0xff, 0x90, 0x48, 0x8b,
        0x45, 0x60, 0xc6, 0x04, 0x30, 0xff, 0x48, 0xff, 0xc6, 0x48, 0x89, 0x75, 0x68, 0x48, 0x85, 0xf6, 0x74, 0x0d,
        0x4b, 0x8d, 0x0c, 0x2c, 0xf6, 0x01, 0x01, 0x74, 0x12, 0x31, 0xc0, 0xeb, 0x22, 0x48, 0x89, 0xd9, 0xe8, 0xfb,
        0x79, 0x06, 0x00, 0x90, 0xe9, 0x94, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x41, 0x08, 0x0f, 0x10, 0x41, 0x20, 0x0f,
        0x29, 0x45, 0xc0, 0x0f, 0x10, 0x41, 0x10, 0x0f, 0x29, 0x45, 0xb0, 0x48, 0x8b, 0x4d, 0x68, 0x48, 0x8d, 0x55,
        0x40, 0x48, 0x89, 0x4a, 0x10, 0x0f, 0x10, 0x45, 0x58, 0x0f, 0x11, 0x02, 0x48, 0x89, 0x45, 0x18, 0x0f, 0x28,
        0x45, 0xb0, 0x0f, 0x28, 0x4d, 0xc0, 0x41, 0x0f, 0x11, 0x4f, 0x10, 0x41, 0x0f, 0x11, 0x07, 0x48, 0x8b, 0xb5,
        0x90, 0x00, 0x00, 0x00, 0x48, 0x3b, 0xb5, 0x80, 0x00, 0x00, 0x00, 0x75, 0x0d, 0x48, 0x8d, 0x8d, 0x80, 0x00,
        0x00, 0x00, 0xe8, 0x3d, 0x06, 0xf8, 0xff, 0x90, 0x48, 0x8b, 0x85, 0x88, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf1,
        0x48, 0xc1, 0xe1, 0x06, 0x0f, 0x10, 0x45, 0x18, 0x0f, 0x10, 0x4d, 0x28, 0x0f, 0x10, 0x55, 0x38, 0x0f, 0x10,
        0x5d, 0x48, 0x0f, 0x11, 0x5c, 0x08, 0x30, 0x0f, 0x11, 0x54, 0x08, 0x20, 0x0f, 0x11, 0x4c, 0x08, 0x10, 0x0f,
        0x11, 0x04, 0x08, 0x48, 0xff, 0xc6, 0x48, 0x89, 0xb5, 0x90, 0x00, 0x00, 0x00, 0x49, 0x83, 0xc4, 0x40, 0x48,
        0xff, 0xc7, 0xe9, 0xd8, 0xfe, 0xff, 0xff,
    ];

    // ASM: the Linux gear menu loop from its table lea to the back edge, `cmp r14, 0x1b8` at +0xc,
    // `cmp r14, 0x178` at +0x4c, `add r14, 0x40` before the jmp.
    const LINUX_GEAR_MENU: [u8; 324] = [
        0x4c, 0x8d, 0x3d, 0x7e, 0x32, 0x76, 0x0e, 0x4c, 0x8d, 0x6c, 0x24, 0x38, 0x49, 0x81, 0xfe, 0xb8, 0x01, 0x00,
        0x00, 0x0f, 0x84, 0x2b, 0x01, 0x00, 0x00, 0x4b, 0x8b, 0x44, 0x3e, 0xf8, 0x4b, 0x8b, 0x0c, 0x3e, 0x48, 0x01,
        0xc1, 0x48, 0x89, 0x44, 0x24, 0x58, 0x48, 0x89, 0x4c, 0x24, 0x60, 0x48, 0x8d, 0x44, 0x24, 0x08, 0x48, 0x89,
        0x44, 0x24, 0x68, 0x4c, 0x89, 0xef, 0x48, 0x8d, 0x74, 0x24, 0x58, 0xff, 0x15, 0xde, 0x25, 0x12, 0x0f, 0x48,
        0x8b, 0x6c, 0x24, 0x48, 0x49, 0x81, 0xfe, 0x78, 0x01, 0x00, 0x00, 0x75, 0x21, 0x48, 0x3b, 0x6c, 0x24, 0x38,
        0x75, 0x09, 0x4c, 0x89, 0xef, 0xff, 0x15, 0x18, 0x0a, 0x12, 0x0f, 0x48, 0x8b, 0x44, 0x24, 0x40, 0xc6, 0x04,
        0x28, 0xff, 0x48, 0xff, 0xc5, 0x48, 0x89, 0x6c, 0x24, 0x48, 0x48, 0x85, 0xed, 0x74, 0x0c, 0x43, 0xf6, 0x44,
        0x3e, 0xc8, 0x01, 0x74, 0x12, 0x31, 0xc0, 0xeb, 0x2f, 0x4c, 0x89, 0xef, 0xff, 0x15, 0x45, 0x23, 0x11, 0x0f,
        0xe9, 0xa6, 0x00, 0x00, 0x00, 0x4b, 0x8b, 0x44, 0x3e, 0xd0, 0x43, 0x0f, 0x10, 0x44, 0x3e, 0xe8, 0x0f, 0x29,
        0x84, 0x24, 0xe0, 0x00, 0x00, 0x00, 0x43, 0x0f, 0x10, 0x44, 0x3e, 0xd8, 0x0f, 0x29, 0x84, 0x24, 0xd0, 0x00,
        0x00, 0x00, 0x48, 0x8b, 0x4c, 0x24, 0x48, 0x49, 0x89, 0x4c, 0x24, 0x10, 0x0f, 0x10, 0x44, 0x24, 0x38, 0x41,
        0x0f, 0x11, 0x04, 0x24, 0x48, 0x89, 0x44, 0x24, 0x58, 0x0f, 0x28, 0x84, 0x24, 0xd0, 0x00, 0x00, 0x00, 0x0f,
        0x28, 0x8c, 0x24, 0xe0, 0x00, 0x00, 0x00, 0x0f, 0x11, 0x4b, 0x10, 0x0f, 0x11, 0x03, 0x48, 0x8b, 0x6c, 0x24,
        0x20, 0x48, 0x3b, 0x6c, 0x24, 0x10, 0x75, 0x0b, 0x48, 0x8d, 0x7c, 0x24, 0x10, 0xff, 0x15, 0x98, 0x09, 0x12,
        0x0f, 0x48, 0x8b, 0x44, 0x24, 0x18, 0x48, 0x89, 0xe9, 0x48, 0xc1, 0xe1, 0x06, 0x0f, 0x10, 0x44, 0x24, 0x58,
        0x0f, 0x10, 0x4c, 0x24, 0x68, 0x0f, 0x10, 0x54, 0x24, 0x78, 0x0f, 0x10, 0x9c, 0x24, 0x88, 0x00, 0x00, 0x00,
        0x0f, 0x11, 0x5c, 0x08, 0x30, 0x0f, 0x11, 0x54, 0x08, 0x20, 0x0f, 0x11, 0x4c, 0x08, 0x10, 0x0f, 0x11, 0x04,
        0x08, 0x48, 0xff, 0xc5, 0x48, 0x89, 0x6c, 0x24, 0x20, 0x49, 0x83, 0xc6, 0x40, 0xe9, 0xc8, 0xfe, 0xff, 0xff,
    ];

    // ASM: lea r13, [table]; xor edi, edi; cmp r12, 0x180; je out; cmp rdi, 5; jne skip;
    // mov byte ptr [rax+rsi], 0xff; skip: add r12, 0x40; inc rdi; jmp to the cmp r12; out: ret.
    const LOOP: [u8; 45] = [
        0x4c, 0x8d, 0x2d, 0x00, 0x10, 0x00, 0x00, 0x31, 0xff, 0x49, 0x81, 0xfc, 0x80, 0x01, 0x00, 0x00, 0x0f, 0x84,
        0x16, 0x00, 0x00, 0x00, 0x48, 0x83, 0xff, 0x05, 0x75, 0x04, 0xc6, 0x04, 0x30, 0xff, 0x49, 0x83, 0xc4, 0x40,
        0x48, 0xff, 0xc7, 0xe9, 0xdd, 0xff, 0xff, 0xff, 0xc3,
    ];

    fn loop_use(bytes: &[u8]) -> TableUse {
        table_use(&decoded(0x1000, bytes), 0x1000, false, false, &[0x100c])
    }

    #[test]
    fn the_windows_gear_menu_tests_the_last_section_by_index() {
        let code = decoded(0x1000, &WINDOWS_GEAR_MENU);
        assert_eq!(
            table_use(&code, 0x1000, false, false, &[0x1014]),
            TableUse::LogOut(LogOut::Index(0x1051))
        );
    }

    #[test]
    fn the_linux_gear_menu_tests_the_last_section_by_offset() {
        let code = decoded(0x1000, &LINUX_GEAR_MENU);
        assert_eq!(
            table_use(&code, 0x1000, false, false, &[0x100f, 0x104f]),
            TableUse::LogOut(LogOut::Offset(0x104f))
        );
    }

    #[test]
    fn a_linux_offset_test_below_the_last_section_is_unknown() {
        let mut bytes = LINUX_GEAR_MENU;
        bytes[0x4f] = 0x38;
        assert_eq!(
            table_use(&decoded(0x1000, &bytes), 0x1000, false, false, &[0x100f]),
            TableUse::Unknown
        );
    }

    #[test]
    fn a_linux_offset_test_of_a_register_other_than_the_table_counter_is_unknown() {
        let mut bytes = LINUX_GEAR_MENU;
        bytes[0x4e] = 0xfd;
        assert_eq!(
            table_use(&decoded(0x1000, &bytes), 0x1000, false, false, &[0x100f, 0x104f]),
            TableUse::Unknown
        );
    }

    #[test]
    fn an_unknown_read_in_a_function_with_a_moved_read_is_refused() {
        let moved = HashSet::from([0x200, 0x300]);
        assert_eq!(
            native_starts(vec![(0x110, 0x100), (0x210, 0x200)], &moved),
            Err(
                "settings section table read at 0x210 is unknown and shares the function at 0x200 with a moved read"
                    .to_owned()
            )
        );
        assert_eq!(
            native_starts(vec![(0x110, 0x100), (0x410, 0x400)], &moved),
            Ok(vec![0x110, 0x410])
        );
    }

    #[test]
    fn the_smallest_gear_menu_loop_tests_the_last_section_by_index() {
        assert_eq!(loop_use(&LOOP), TableUse::LogOut(LogOut::Index(0x1019)));
    }

    #[test]
    fn a_compare_of_a_register_the_loop_does_not_count_is_unknown() {
        let mut bytes = LOOP;
        bytes[24] = 0xf8;
        assert_eq!(loop_use(&bytes), TableUse::Unknown);
    }

    #[test]
    fn a_counter_the_loop_also_writes_elsewhere_is_unknown() {
        let mut bytes = LOOP.to_vec();
        bytes[18] = 0x19;
        bytes.splice(39..44, [0x48, 0xff, 0xc7, 0xe9, 0xda, 0xff, 0xff, 0xff]);
        assert_eq!(loop_use(&bytes), TableUse::Unknown);
    }

    // ASM: lea r13, [table]; xor edi, edi; cmp r12, 0x180; je out; test byte ptr [r12+r13], 1; je over;
    // inc rdi; over: cmp rdi, 5; jne skip; mov byte ptr [rax+rsi], 0xff; skip: add r12, 0x40; jmp to the
    // cmp r12; out: ret.
    const SKIPPED_STEP: [u8; 52] = [
        0x4c, 0x8d, 0x2d, 0x00, 0x10, 0x00, 0x00, 0x31, 0xff, 0x49, 0x81, 0xfc, 0x80, 0x01, 0x00, 0x00, 0x0f, 0x84,
        0x1d, 0x00, 0x00, 0x00, 0x43, 0xf6, 0x04, 0x2c, 0x01, 0x74, 0x03, 0x48, 0xff, 0xc7, 0x48, 0x83, 0xff, 0x05,
        0x75, 0x04, 0xc6, 0x04, 0x30, 0xff, 0x49, 0x83, 0xc4, 0x40, 0xe9, 0xd6, 0xff, 0xff, 0xff, 0xc3,
    ];

    #[test]
    fn a_counter_step_a_branch_in_the_loop_skips_is_unknown() {
        assert_eq!(loop_use(&SKIPPED_STEP), TableUse::Unknown);
    }

    // ASM: lea r13, [table]; xor edi, edi; cmp r12, 0x180; je out; cmp rdi, 5; jne skip;
    // mov byte ptr [rax+rsi], 0xff; skip: add r12, 0x40; inc rdi; test al, al; jne cold; jmp to the cmp r12;
    // cold: inc rdi; jmp to the cmp r12; out: ret.
    const COLD_STEP: [u8; 57] = [
        0x4c, 0x8d, 0x2d, 0x00, 0x10, 0x00, 0x00, 0x31, 0xff, 0x49, 0x81, 0xfc, 0x80, 0x01, 0x00, 0x00, 0x0f, 0x84,
        0x22, 0x00, 0x00, 0x00, 0x48, 0x83, 0xff, 0x05, 0x75, 0x04, 0xc6, 0x04, 0x30, 0xff, 0x49, 0x83, 0xc4, 0x40,
        0x48, 0xff, 0xc7, 0x84, 0xc0, 0x75, 0x05, 0xe9, 0xd9, 0xff, 0xff, 0xff, 0x48, 0xff, 0xc7, 0xe9, 0xd1, 0xff,
        0xff, 0xff, 0xc3,
    ];

    #[test]
    fn a_counter_also_stepped_past_the_first_back_jump_is_unknown() {
        assert_eq!(loop_use(&COLD_STEP), TableUse::Unknown);
    }

    #[test]
    fn a_branch_other_than_jne_is_unknown() {
        let mut bytes = LOOP;
        bytes[26] = 0x72;
        assert_eq!(loop_use(&bytes), TableUse::Unknown);
    }

    #[test]
    fn a_log_out_push_the_branch_does_not_skip_is_unknown() {
        let mut bytes = LOOP;
        bytes[27] = 0;
        assert_eq!(loop_use(&bytes), TableUse::Unknown);
    }

    #[test]
    fn a_compare_of_another_section_is_unknown() {
        let mut bytes = LOOP;
        bytes[25] = 4;
        assert_eq!(loop_use(&bytes), TableUse::Unknown);
    }

    #[test]
    fn a_table_counter_with_another_stride_is_unknown() {
        let mut bytes = LOOP;
        bytes[35] = 0x38;
        assert_eq!(loop_use(&bytes), TableUse::Unknown);
    }

    #[test]
    fn a_loop_without_a_located_bound_is_unknown() {
        assert_eq!(
            table_use(&decoded(0x1000, &LOOP), 0x1000, false, false, &[]),
            TableUse::Unknown
        );
    }

    #[test]
    fn a_table_read_without_the_log_out_push_is_unknown() {
        let mut bytes = WINDOWS_GEAR_MENU;
        bytes[113] = 0xfe;
        assert_eq!(
            table_use(&decoded(0x1000, &bytes), 0x1000, false, false, &[0x1014]),
            TableUse::Unknown
        );
    }

    #[test]
    fn a_log_out_test_in_the_row_builder_or_an_end_loop_is_not_moved() {
        let code = decoded(0x1000, &LOOP);
        assert_eq!(
            table_use(&code, 0x1000, true, false, &[0x100c]),
            TableUse::Unmoved(LogOut::Index(0x1019))
        );
        assert_eq!(
            table_use(&code, 0x1000, false, true, &[0x100c]),
            TableUse::Unmoved(LogOut::Index(0x1019))
        );
        let mut bytes = LOOP;
        bytes[28] = 0x90;
        bytes[29..32].copy_from_slice(&[0x90; 3]);
        assert_eq!(
            table_use(&decoded(0x1000, &bytes), 0x1000, true, false, &[0x100c]),
            TableUse::Rows
        );
        assert_eq!(
            table_use(&decoded(0x1000, &bytes), 0x1000, false, true, &[0x100c]),
            TableUse::End
        );
    }

    #[test]
    fn finds_the_row_builders_last_section_test_before_its_divider() {
        // ASM: test dil, 1; jne; cmp rbx, 5; je; lea rdx, [rbp+0xb90]; mov dword ptr [rdx], 7.
        let windows = [
            0x40, 0xf6, 0xc7, 0x01, 0x75, 0x2e, 0x48, 0x83, 0xfb, 0x05, 0x74, 0x6a, 0x48, 0x8d, 0x95, 0x90, 0x0b, 0x00,
            0x00, 0xc7, 0x02, 0x07, 0x00, 0x00, 0x00,
        ];
        assert_eq!(row_last_section_tests(&decoded(0x1000, &windows)), [0x1009]);
        // ASM: test bl, 1; jne; cmp r14, 5; je; lea rsi, [rsp+0xb70]; mov dword ptr [rsi], 7.
        let linux = [
            0xf6, 0xc3, 0x01, 0x75, 0x21, 0x49, 0x83, 0xfe, 0x05, 0x74, 0x44, 0x48, 0x8d, 0xb4, 0x24, 0x70, 0x0b, 0x00,
            0x00, 0xc7, 0x06, 0x07, 0x00, 0x00, 0x00,
        ];
        assert_eq!(row_last_section_tests(&decoded(0x1000, &linux)), [0x1008]);
        // ASM: test bl, 1; jne; cmp qword ptr [rsp+0x128], 5; je; mov dword ptr [rsp+0xa80], 7.
        let spilled = [
            0xf6, 0xc3, 0x01, 0x75, 0x58, 0x48, 0x83, 0xbc, 0x24, 0x28, 0x01, 0x00, 0x00, 0x05, 0x0f, 0x84, 0x9e, 0x00,
            0x00, 0x00, 0xc7, 0x84, 0x24, 0x80, 0x0a, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00,
        ];
        assert_eq!(row_last_section_tests(&decoded(0x1000, &spilled)), [0x100d]);
        let mut other = windows;
        other[21] = 8;
        assert_eq!(row_last_section_tests(&decoded(0x1000, &other)), Vec::<usize>::new());
    }

    #[test]
    fn locates_windows_arm64_raster_builders() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        if !image.arm64 {
            return;
        }
        let raster = Raster::resolve(&image, size_of::<super::super::Svg>()).unwrap();
        assert_eq!(raster.last, RasterArg::App);
        let mut pins = Pins::open(&image, "gpui.raster");
        pins.address("construct", raster.construct);
        pins.address("add", raster.add);
        pins.pin("style_box_offset", Offset(raster.style_box));
        pins.pin("source", raster.source.map(|at| Address(at - image.base)));
        pins.address("asset_loader", asset_loader(&image).unwrap());
    }

    #[test]
    fn locates_windows_arm64_div_style() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        if !image.arm64 {
            return;
        }
        let basics = basics(&image).unwrap();
        let (interactivity, style) =
            super::super::surface_resolver::div_style_access(&image, basics.style_mut).unwrap();
        let mut pins = Pins::open(&image, "gpui.div");
        pins.address("new", basics.div_new);
        pins.address("location", basics.location);
        pins.address("style_mut", basics.style_mut);
        pins.pin("interactivity_offset", Offset(interactivity));
        pins.pin("style_offset", Offset(style));
        pins.pin("children_offset", Offset(basics.children));
    }

    fn located(variable: &str) -> Option<(Vec<u64>, Image, Builders)> {
        let (memory, image) = load(variable)?;
        let basics = basics(&image).unwrap();
        let builders = builders(&image, &basics, size_of::<super::super::Switch>(), 0x400, 0x600).unwrap();
        let sidebar = sidebar(&image, &SIDEBAR_ICONS).unwrap();
        let (svg, raster) = (builders.svg.as_ref().unwrap(), builders.raster.as_ref().unwrap());
        assert!(svg.drawable.is_some(), "{variable}: SVG drawable unavailable");
        assert!(sidebar.last_native_page > 0 && sidebar.last_native_page < 100);

        let mut pins = Pins::open(&image, "gpui.builders");
        for (name, at) in [
            ("div_new", basics.div_new),
            ("location", basics.location),
            ("div_flex", basics.div_flex),
            ("flex_col", basics.flex_col),
            ("style_mut", basics.style_mut),
            ("text_block", basics.text_block),
            ("div_child", basics.div_child),
            ("into_any", basics.into_any),
            ("div_child_button", basics.div_child_button),
            ("div_child_text", basics.div_child_text),
            ("push", basics.push),
            ("allocate", builders.allocate),
            ("switch_new", builders.switch_new),
            ("switch_into_div", builders.switch_into_div),
            ("button_new", builders.button_new),
            ("svg.new", svg.new),
            ("svg.path", svg.path),
            ("svg.into_any", svg.into_any),
            ("raster.construct", raster.construct),
            ("raster.add", raster.add),
        ] {
            pins.address(name, at);
        }
        for (name, offset) in [
            ("widgets.children_offset", basics.children),
            ("widgets.switch_change_offset", builders.switch_change),
            ("widgets.button_click_offset", builders.button_click),
            ("widgets.button_variant_offset", builders.button_variant),
        ] {
            pins.pin(name, Offset(offset));
        }
        let l = &builders.layout;
        for (name, offset) in [
            ("layout.size_offset", l.size),
            ("layout.max_size_offset", l.max_size),
            ("layout.padding_offset", l.padding),
            ("layout.gap_offset", l.gap),
            ("layout.align_items_offset", l.align_items),
            ("layout.justify_content_offset", l.justify_content),
            ("layout.corner_radii_offset", l.corner_radii),
            ("layout.border_widths_offset", l.border_widths),
            ("layout.border_color_offset", l.border_color),
            ("layout.background_offset", l.background),
            ("layout.position_offset", l.position),
            ("layout.inset_offset", l.inset),
            ("layout.text_color_offset", l.text_color),
            ("layout.font_size_offset", l.font_size),
            ("layout.font_weight_offset", l.font_weight),
            ("layout.line_height_offset", l.line_height),
            ("layout.white_space_offset", l.white_space),
            ("layout.text_overflow_offset", l.text_overflow),
            ("layout.line_clamp_offset", l.line_clamp),
            ("layout.min_size_offset", l.min_size),
            ("layout.overflow_offset", l.overflow),
            ("layout.opacity_offset", l.opacity),
            ("layout.flex_wrap_offset", l.flex_wrap),
            ("layout.flex_basis_offset", l.flex_basis),
            ("layout.flex_grow_offset", l.flex_grow),
            ("layout.flex_shrink_offset", l.flex_shrink),
            ("svg.style_box_offset", svg.style_box),
            ("raster.style_box_offset", raster.style_box),
        ] {
            pins.pin(name, Offset(offset));
        }
        pins.pin("layout.font_family_offset", l.font_family.map(Offset));
        pins.pin("raster.source", raster.source.map(|at| Address(at - image.base)));
        pins.pin("widgets.switch_size", Size(builders.switch_size));
        pins.pin("widgets.button_size", Size(builders.button_size));
        drop(pins);

        let s = &sidebar;
        let mut pins = Pins::open(&image, "settings.sidebar");
        for (name, at) in [
            ("render", s.render),
            ("nav", s.nav),
            ("label", s.label),
            ("label_ctor", s.label_ctor),
            ("normalize", s.normalize),
            ("parent", s.parent),
            ("table", s.table),
            ("icon_table", s.icon_table),
            ("asset_loader", asset_loader(&image).unwrap()),
        ] {
            pins.address(name, at);
        }
        pins.pin("page_offset", Offset(s.page_at));
        let [settings, clock, qr_code] = s.icons[..] else {
            panic!("{variable}: {} sidebar icons", s.icons.len());
        };
        for (name, id) in [
            ("icons.settings", settings),
            ("icons.clock", clock),
            ("icons.qr_code", qr_code),
        ] {
            pins.pin(name, Id(usize::from(id)));
        }
        pins.addresses("table_starts", s.table_reads.iter().map(|read| read.start));
        pins.addresses("native_starts", s.native_starts.iter().copied());
        pins.addresses(
            "table_ends",
            s.table_reads.iter().flat_map(|read| read.ends.iter().copied()),
        );
        pins.addresses("bounds", s.bounds.iter().map(|bound| bound.at));
        pins.addresses("last_section_tests", s.last_section_tests.iter().copied());
        pins.addresses("icon_sites", s.icon_sites.iter().copied());
        drop(pins);
        Some((memory, image, builders))
    }

    #[test]
    fn linux_arm64_switch_and_button_callbacks_share_the_allocator() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_ELF") else {
            return;
        };
        if !image.arm64 {
            return;
        }
        let mut pins = Pins::open(&image, "gpui.callbacks");
        let mut allocators = Vec::new();
        for (anchor_name, count) in [("a11y-image-descriptions", 8), ("phoenix-updates-sign-in", 3)] {
            let site = anchor(&image, anchor_name.as_bytes()).unwrap();
            let mut found = direct_calls(&image, site, 0x300, false)
                .unwrap()
                .into_iter()
                .take(count)
                .filter(|&setter| callback_layout(&image, setter).is_ok())
                .filter_map(|setter| callback_allocator(&image, setter).ok());
            allocators.push(found.next().unwrap());
            assert!(found.next().is_none());
        }
        assert_eq!(allocators[0], allocators[1]);
        pins.address("allocate", allocators[0]);
    }

    #[test]
    fn locates_windows_builders() {
        let Some((_memory, _image, builders)) = located("KITTYCORD_TEST_PE") else {
            return;
        };
        assert_eq!(builders.raster.map(|raster| raster.last), Ok(RasterArg::App));
    }

    #[test]
    fn locates_linux_builders() {
        located("KITTYCORD_TEST_ELF");
    }

    #[test]
    fn locates_macos_builders() {
        located("KITTYCORD_TEST_MACHO");
    }
}
