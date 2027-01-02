use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};

use super::{Image, Ins, OPERATION_SIZE, Operation, locate};
use crate::components::gpui::{
    surface_css::{self, Part},
    surface_resolver::x64_function,
};

use crate::utils::{arguments, hook::Hook};

pub(super) struct Sites {
    calls: Vec<(usize, Part)>,
}

impl Sites {
    pub(super) fn locate(image: &Image, insertion: usize) -> Self {
        let args = locate::abi(image).0;
        let atlas = image.find(b"the atlas built no tile");
        let mut calls = Vec::new();
        for site in image.callers(insertion) {
            let Some(start) = image.function_start(site) else {
                continue;
            };
            if image.arm64 {
                let Some((_, end)) = image.function_bounds(site) else {
                    continue;
                };
                let Ok(body) = locate::decode_arm64(image, start, end - start) else {
                    continue;
                };
                let at = (site - start) / 4;
                let setup = &body[at.saturating_sub(45)..at];
                let Some(base) = setup.iter().rev().take(4).find_map(|(_, ins)| match ins {
                    Ins::Add { rd: 1, rn: 31, imm, .. } => Some(*imm),
                    _ => None,
                }) else {
                    continue;
                };
                let tag = |n| {
                    setup.windows(2).any(|pair| {
                        let Ins::Mov { rd, imm } = pair[0].1 else { return false };
                        imm == n
                            && matches!(pair[1].1,
                                Ins::Store { rt, rn: 31, offset, size: 8, .. }
                                | Ins::StorePair { rt, rn: 31, offset, size: 8, .. }
                                if rt == rd && offset == base
                            )
                    })
                };
                let pair = |delta| {
                    setup.iter().any(|(_, ins)| {
                        matches!(ins,
                            Ins::StorePair { rn: 31, offset, size: 4, simd: true, .. } if *offset == base + delta
                        )
                    })
                };
                let part = if tag(6)
                    && pair(0x58)
                    && pair(0x50)
                    && setup
                        .iter()
                        .any(|(_, i)| matches!(i,Ins::Store{rn:31,offset,size:16,simd:true,..} if *offset==base+0x60))
                {
                    Part::Icon
                } else if tag(6)
                    && pair(0x58)
                    && (pair(0x50)
                        || setup.iter().any(
                            |(_, i)| matches!(i,Ins::Store{rn:31,offset,size:8,simd:true,..} if *offset==base+0x50),
                        ))
                    && setup.iter().any(|(_, i)| matches!(i, Ins::Mov { imm: 7, .. }))
                {
                    Part::Text
                } else if tag(8)
                    && body
                        .iter()
                        .any(|(_, i)| matches!(i,Ins::Add{rd:21,rn:31,imm,..} if *imm==base))
                    && setup.iter().any(|(_, i)| {
                        matches!(
                            i,
                            Ins::Store {
                                rn: 21,
                                offset: 0x58,
                                size: 16,
                                simd: true,
                                ..
                            }
                        )
                    })
                {
                    Part::Image
                } else {
                    continue;
                };
                calls.push((site + 4, part));
                continue;
            }
            let Some(code) = x64_function(image, start) else {
                continue;
            };
            let Some(at) = code.iter().position(|i| i.ip() as usize == site) else {
                continue;
            };
            let setup = &code[at.saturating_sub(50)..at];
            let Some(arg) = setup.iter().rev().take(4).find(|i| {
                i.mnemonic() == Mnemonic::Lea
                    && i.op0_register() == args[1]
                    && matches!(i.memory_base(), Register::RBP | Register::RSP)
            }) else {
                continue;
            };
            let stores = |offset, size| {
                setup.iter().filter(move |i| {
                    i.op0_kind() == OpKind::Memory
                        && i.memory_base() == arg.memory_base()
                        && i.memory_index() == Register::None
                        && i.memory_displacement64() == arg.memory_displacement64().wrapping_add(offset)
                        && i.memory_size().size() == size
                })
            };
            let tag = |value| {
                stores(0, 8).any(|i| {
                    i.mnemonic() == Mnemonic::Mov
                        && i.op1_kind() == OpKind::Immediate32to64
                        && i.immediate32to64() == value
                })
            };
            let part = if tag(6)
                && stores(0x50, 8).any(|i| matches!(i.mnemonic(), Mnemonic::Movlps | Mnemonic::Movsd))
                && stores(0x58, 4).any(|i| i.mnemonic() == Mnemonic::Movss)
                && stores(0x5c, 4).any(|i| i.mnemonic() == Mnemonic::Movss)
            {
                if tag(7) && stores(0x60, 8).any(|i| i.mnemonic() == Mnemonic::Movlps) {
                    Part::Text
                } else if !tag(7) && stores(0x60, 16).any(|i| i.mnemonic() == Mnemonic::Movups) {
                    Part::Icon
                } else {
                    continue;
                }
            } else if tag(8)
                && code
                    .iter()
                    .any(|i| i.is_ip_rel_memory_operand() && atlas.contains(&(i.ip_rel_memory_address() as usize)))
                && stores(0x58, 16).any(|i| {
                    i.mnemonic() == Mnemonic::Movups
                        && setup
                            .iter()
                            .any(|mul| mul.mnemonic() == Mnemonic::Mulps && mul.op0_register() == i.op1_register())
                })
            {
                Part::Image
            } else {
                continue;
            };
            calls.push((code[at].next_ip() as usize, part));
        }
        Self { calls }
    }

    pub(super) unsafe fn apply(
        &self,
        caller: usize,
        scene: *mut u8,
        operation: *mut u8,
        copy: &mut Operation,
        sites: &super::Sites,
    ) -> Option<*mut u8> {
        let &(_, part) = self.calls.iter().find(|(address, _)| *address == caller)?;
        let values = surface_css::paint_style(part)?;
        if operation.is_null() || scene.is_null() {
            return None;
        }
        let out = copy.0.as_mut_ptr().cast::<u8>();
        // SAFETY: the matched painter passes an owned scene record. Only its verified color or corner slots are initialized floats.
        unsafe {
            let tag = operation.cast::<u64>().read_unaligned();
            if !matches!((part, tag), (Part::Text, 6 | 7) | (Part::Icon, 6) | (Part::Image, 8)) {
                return None;
            }
            out.copy_from_nonoverlapping(operation, OPERATION_SIZE);
            if part == Part::Image {
                let window = (scene as usize).checked_sub(sites.replay.next_scene)?;
                let scale = ((window + sites.scale) as *const f32).read_unaligned();
                if !scale.is_finite() || scale <= 0.0 {
                    return None;
                }
                for (index, radius) in values.radii.into_iter().enumerate() {
                    if let Some(radius) = radius {
                        out.add(0x58 + index * 4).cast::<f32>().write_unaligned(radius * scale);
                    }
                }
            } else {
                let mut color = values.color?;
                color[3] *= operation.add(0x5c).cast::<f32>().read_unaligned();
                out.add(0x50).cast::<[f32; 4]>().write_unaligned(color);
            }
        }
        Some(out)
    }
}

static QUAD: AtomicUsize = AtomicUsize::new(0);

fn quad_painter(image: &Image, insertion: usize, scale: usize) -> Option<usize> {
    let mut candidates = std::collections::BTreeSet::new();
    for site in image.callers(insertion) {
        let Some(start) = image.function_start(site) else {
            continue;
        };
        if image.arm64 {
            let Some((_, end)) = image.function_bounds(site) else {
                continue;
            };
            let Ok(body) = locate::decode_arm64(image, start, end - start) else {
                continue;
            };
            let reads = [
                (0x4c, 8),
                (0x54, 8),
                (0x18, 4),
                (0x2c, 4),
                (0x5c, 16),
                (0x6c, 4),
                (0x74, 4),
                (0x7c, 8),
                (0x84, 4),
            ];
            if reads.iter().all(|&(at, width)| {
                body.iter().any(|(_, i)| {
                    matches!(i,
                        Ins::Load { rn: 1, offset, size, simd: true, .. }
                        | Ins::LoadPair { rn: 1, offset, size, simd: true, .. }
                        if *offset == at && *size == width
                    )
                })
            }) && arguments::forwards(image, start, 2).is_ok()
            {
                candidates.insert(start);
            }
            continue;
        }
        let args = locate::abi(image).0;
        let saved = if args[1] == Register::RDX {
            Register::RDI
        } else {
            Register::R14
        };
        let Some(body) = x64_function(image, start) else {
            continue;
        };
        let reads = |base, offset, size| {
            body.iter().any(|i| {
                i.op1_kind() == OpKind::Memory
                    && i.memory_base() == base
                    && i.memory_index() == Register::None
                    && i.memory_displacement64() == offset
                    && i.memory_size().size() == size
            })
        };
        if reads(args[0], scale as u64, 4)
            && body
                .iter()
                .take(24)
                .any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == saved && i.op1_register() == args[1])
            && [0x4c, 0x54].into_iter().all(|at| reads(args[1], at, 8))
            && [0x18, 0x2c, 0x40, 0x68, 0x6c, 0x70, 0x74, 0x78, 0x84]
                .into_iter()
                .all(|at| reads(saved, at, 4))
            && [0x5c, 0x7c].into_iter().all(|at| reads(saved, at, 16))
            && arguments::forwards(image, start, 2).is_ok()
        {
            candidates.insert(start);
        }
    }
    if candidates.len() != 1 {
        return None;
    }
    candidates.pop_first()
}

pub(super) fn install_quad(image: &Image, insertion: usize, scale: usize) -> Result<(), String> {
    let painter = quad_painter(image, insertion, scale).ok_or("quad painter unavailable")?;
    // SAFETY: the painter reads the verified quad fields through its second argument.
    let hook = unsafe { Hook::install(painter, paint_quad as *const () as usize, &QUAD)? };
    std::mem::forget(hook);
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Quad {
    border_style: u32,
    fill: [u32; 2],
    color: [f32; 4],
    gradient: [std::mem::MaybeUninit<u8>; 48],
    bounds: [f32; 4],
    radii: [f32; 4],
    widths: [f32; 4],
    border: [f32; 4],
}

const _: () = assert!(size_of::<Quad>() == 0x8c);

impl Quad {
    fn apply(&mut self, style: surface_css::PaintStyle) {
        if let Some((mut color, tint)) = style.fill
            && (!tint || self.fill == [0, 0])
        {
            if tint {
                color[3] *= self.color[3];
            }
            self.fill = [0, 0];
            self.color = color;
        }
        if let Some(border) = style.color {
            self.border = border;
        }
        for i in 0..4 {
            if let Some(radius) = style.radii[i] {
                self.radii[i] = radius;
            }
            if let Some(width) = style.borders[i] {
                self.widths[i] = width;
            }
        }
    }
}

unsafe extern "C-unwind" fn paint_quad(window: usize, quad: *const Quad) {
    type Paint = unsafe extern "C-unwind" fn(usize, *const Quad);
    // SAFETY: the verified painter borrows a by-value quad for this call only.
    unsafe {
        let original: Paint = std::mem::transmute(QUAD.load(Ordering::Acquire));
        let Some(style) = std::panic::catch_unwind(|| surface_css::paint_style(Part::Box))
            .ok()
            .flatten()
        else {
            return original(window, quad);
        };
        let mut copy = quad.read_unaligned();
        copy.apply(style);
        original(window, &copy);
    }
}

#[unsafe(naked)]
pub(super) unsafe extern "C-unwind" fn entry(_: *mut u8, _: *mut u8) -> usize {
    // ASM: pass the caller address in the third argument register of each ABI.
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!("mov x2, x30","b {}",sym super::insert);
    #[cfg(all(not(windows), target_arch = "x86_64"))]
    core::arch::naked_asm!("mov rdx, [rsp]","jmp {}",sym super::insert);
    #[cfg(all(windows, target_arch = "x86_64"))]
    core::arch::naked_asm!("mov r8, [rsp]", "jmp {}", sym super::insert);
}

#[test]
fn quad_tint_preserves_the_native_fade_and_geometry() {
    let mut quad = Quad {
        border_style: 0,
        fill: [0, 0],
        color: [0.0, 0.0, 1.0, 0.25],
        gradient: [std::mem::MaybeUninit::uninit(); 48],
        bounds: [4.0; 4],
        radii: [0.0; 4],
        widths: [1.0; 4],
        border: [0.0; 4],
    };
    let style = surface_css::PaintStyle {
        fill: Some(([0.5; 4], true)),
        radii: [Some(8.0), None, None, None],
        ..Default::default()
    };
    quad.apply(style);
    assert_eq!(quad.color, [0.5, 0.5, 0.5, 0.125]);
    assert_eq!(quad.radii, [8.0, 0.0, 0.0, 0.0]);
    assert_eq!(quad.bounds, [4.0; 4]);
    quad.fill = [1, 0];
    quad.apply(style);
    assert_eq!(quad.color[3], 0.125);
}

#[test]
fn scene_callers_distinguish_glyphs_icons_and_images() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let replay = super::Replay::locate(&image).unwrap();
        assert_eq!(replay.operation_size, OPERATION_SIZE, "{fixture} paint record size");
        let sprites = super::sprite::SpritePaint::locate(&image, replay.entry).unwrap();
        let sites = Sites::locate(&image, sprites.insertion);
        assert!(quad_painter(&image, sprites.insertion, super::window_scale(&image).unwrap()).is_some());
        for (part, expected) in [(Part::Text, 1), (Part::Icon, 2), (Part::Image, 1)] {
            assert_eq!(
                sites.calls.iter().filter(|(_, kind)| *kind == part).count(),
                expected,
                "{part:?}"
            );
        }
    }
}
