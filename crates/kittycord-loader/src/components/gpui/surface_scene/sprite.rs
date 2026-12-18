use iced_x86::{Instruction, Mnemonic, OpKind};

use super::{Image, Ins, NativeMatrix, locate, x64_function};
use crate::components::gpui::surface_transform::Affine;

pub(super) const MATRIX: usize = 0x60;
#[cfg(test)]
const BOUNDS: usize = 0x30;
pub(super) const CLIP: usize = 0x40;
pub(super) const QUAD_BOUNDS: usize = 0xd0;
pub(super) const QUAD_CLIP: usize = 0xe0;

pub(super) struct SpritePaint {
    pub(super) insertion: usize,
    pub(super) geometry: usize,
    pub(super) layers: usize,
    pub(super) quads: bool,
}

impl SpritePaint {
    pub(super) fn locate(image: &Image, replay: usize) -> Option<Self> {
        let mut matches = if image.arm64 {
            let body = arm_body(image, replay)?;
            body.iter()
                .filter_map(|&(pc, ins)| target(image, pc, ins))
                .filter_map(|entry| {
                    let body = arm_body(image, entry)?;
                    let layers = arm_layer_count(&body)?;
                    let (geometry, quads) = body
                        .iter()
                        .take(70)
                        .filter_map(|&(pc, ins)| target(image, pc, ins))
                        .find_map(|call| arm_matrix_fields(image, call).map(|quads| (call, quads)))?;
                    Some(Self {
                        insertion: entry,
                        geometry,
                        layers,
                        quads,
                    })
                })
                .collect::<Vec<_>>()
        } else {
            let body = x64_function(image, replay)?;
            body.iter()
                .filter_map(|ins| locate::call_target(image, ins))
                .filter_map(|entry| {
                    let body = x64_function(image, entry)?;
                    let layers = x64_layer_count(image, &body)?;
                    let (geometry, quads) = body
                        .iter()
                        .take(54)
                        .filter_map(|ins| locate::call_target(image, ins))
                        .find_map(|call| x64_matrix_fields(image, call).map(|quads| (call, quads)))?;
                    Some(Self {
                        insertion: entry,
                        geometry,
                        layers,
                        quads,
                    })
                })
                .collect::<Vec<_>>()
        };
        matches.sort_by_key(|sites| (sites.insertion, sites.geometry));
        matches.dedup_by_key(|sites| (sites.insertion, sites.geometry));
        let [found]: [Self; 1] = matches.try_into().ok()?;
        Some(found)
    }

    // These two sprite records are transformed by Discord's own clipping
    // and draw-order logic. Keep their local bounds and compose into the
    // matrix that both the Scene and compositor consume.
    pub(super) fn project(
        &self,
        tag: u64,
        matrix: NativeMatrix,
        transform: Affine,
        device_scale: f32,
    ) -> Option<NativeMatrix> {
        if !matches!(tag, 6 | 7) {
            return None;
        }
        matrix.after(transform, device_scale)
    }
}

// Past the empty-bounds early return, insertion checks the Scene's layer stack.
fn x64_layer_count(image: &Image, code: &[Instruction]) -> Option<usize> {
    let scene = locate::abi(image).0[0];
    let scene = code.iter().take(16).find_map(|ins| {
        (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == scene)
            .then_some(ins.op0_register())
    })?;
    code.windows(2).take(62).find_map(|ops| {
        let [empty, layers] = ops else { return None };
        (empty.mnemonic() == Mnemonic::Jle
            && layers.mnemonic() == Mnemonic::Cmp
            && layers.op0_kind() == OpKind::Memory
            && layers.memory_base() == scene
            && layers.memory_index() == iced_x86::Register::None
            && layers.memory_size().size() == 8
            && layers.op1_kind() == OpKind::Immediate8to64
            && layers.immediate8to64() == 0)
            .then_some(layers.memory_displacement64() as usize)
    })
}

fn x64_matrix_fields(image: &Image, address: usize) -> Option<bool> {
    let code = x64_function(image, address)?;
    let base = code.windows(7).take(65).find_map(|ops| {
        let [five, _, four, _, translation, _, linear] = ops else {
            return None;
        };
        (five.mnemonic() == Mnemonic::Cmp
            && four.mnemonic() == Mnemonic::Cmp
            && five.op0_register() == four.op0_register()
            && five.op1_kind() == OpKind::Immediate8to64
            && five.immediate8to64() == 5
            && four.op1_kind() == OpKind::Immediate8to64
            && four.immediate8to64() == 4
            && translation.mnemonic() == Mnemonic::Mov
            && translation.op1_kind() == OpKind::Memory
            && translation.memory_displacement64() == (MATRIX + 16) as u64
            && linear.mnemonic() == Mnemonic::Movups
            && linear.op1_kind() == OpKind::Memory
            && linear.memory_displacement64() == MATRIX as u64
            && translation.memory_base() == linear.memory_base())
        .then_some(four.op0_register())
    })?;
    let tables = code
        .iter()
        .filter(|ins| {
            ins.mnemonic() == Mnemonic::Movzx && ins.op1_kind() == OpKind::Memory && ins.memory_size().size() == 1
        })
        .filter_map(|ins| {
            let table = if ins.memory_index() == base {
                ins.memory_base()
            } else if ins.memory_base() == base {
                ins.memory_index()
            } else {
                return None;
            };
            let anchor = code.iter().find(|lea| {
                lea.next_ip() == ins.ip()
                    && lea.mnemonic() == Mnemonic::Lea
                    && lea.op0_register() == table
                    && lea.is_ip_rel_memory_operand()
            });
            image.read(anchor?.ip_rel_memory_address() as usize, 8)
        });
    checked_quad_fields(tables)
}

fn arm_body(image: &Image, start: usize) -> Option<Vec<(usize, Ins)>> {
    let (entry, end) = image.function_bounds(start)?;
    (entry == start).then_some(())?;
    locate::decode_arm64(image, entry, end.checked_sub(entry)?).ok()
}

fn target(image: &Image, pc: usize, instruction: Ins) -> Option<usize> {
    let Ins::Bl(target) = instruction else { return None };
    locate::unwrap_arm64_call(image, pc, target)
}

fn arm_layer_count(code: &[(usize, Ins)]) -> Option<usize> {
    let scene = code.iter().take(16).find_map(|&(_, ins)| match ins {
        Ins::MovReg { rd, rm: 0 } => Some(rd),
        _ => None,
    })?;
    code.windows(3).take(55).find_map(|ops| match *ops {
        [
            (_, Ins::BCond { cond: 13, .. }),
            (
                _,
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    simd: false,
                    ..
                },
            ),
            (_, Ins::Cbz { rt: tested, .. }),
        ] if rn == scene && rt == tested => usize::try_from(offset).ok(),
        _ => None,
    })
}

fn arm_matrix_fields(image: &Image, address: usize) -> Option<bool> {
    let code = arm_body(image, address)?;
    let tag = code.windows(7).take(40).find_map(|ops| {
        let [
            (
                _,
                Ins::Add {
                    rd: 31,
                    rn: five,
                    imm: -5,
                    flags: true,
                },
            ),
            _,
            (
                _,
                Ins::Add {
                    rd: 31,
                    rn: four,
                    imm: -4,
                    flags: true,
                },
            ),
            _,
            (
                _,
                Ins::Load {
                    rn: linear,
                    offset,
                    size: 16,
                    simd: true,
                    ..
                },
            ),
            _,
            (
                _,
                Ins::Load {
                    rn: translation,
                    offset: tail,
                    size: 8,
                    simd: false,
                    ..
                },
            ),
        ] = ops
        else {
            return None;
        };
        (*offset == MATRIX as i64 && *tail == (MATRIX + 16) as i64 && linear == translation && five == four)
            .then_some(*four)
    })?;
    let tables = code.windows(3).filter_map(|ops| {
        let [
            (
                _,
                Ins::Adrp {
                    rd: page,
                    page: address,
                },
            ),
            (
                _,
                Ins::Add {
                    rd: pointer,
                    rn,
                    imm,
                    flags: false,
                },
            ),
            (
                _,
                Ins::LoadIndexed {
                    rn: table,
                    rm,
                    size: 1,
                    simd: false,
                    ..
                },
            ),
        ] = ops
        else {
            return None;
        };
        if page != rn || pointer != table || *rm != tag {
            return None;
        }
        image.read(address.checked_add_signed(*imm as isize)?, 8)
    });
    checked_quad_fields(tables)
}

/// The native clipping routine dispatches bounds and masks through separate
/// tables. Tags 0 and 1 use the fallback quad entry (table slot 7).
fn checked_quad_fields<'a>(tables: impl Iterator<Item = &'a [u8]>) -> Option<bool> {
    let tables: Vec<_> = tables.collect();
    let sprite_clip = tables.iter().find(|offsets| offsets[4..6] == [CLIP as u8; 2])?;
    let quad_bounds = tables
        .iter()
        .any(|offsets| offsets[7] == QUAD_BOUNDS as u8 && offsets[4..6] == [0; 2]);
    Some(quad_bounds && sprite_clip[7] == QUAD_CLIP as u8)
}

#[test]
fn surface_transform_updates_only_verified_native_sprite_matrix_fields() {
    use super::Replay;
    use crate::components::gpui::surface_transform::{Transform, origin};

    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let replay = Replay::locate(&image).unwrap();
        let sites = SpritePaint::locate(&image, replay.entry)
            .unwrap_or_else(|| panic!("{fixture}: native sprite geometry unavailable"));
        assert_ne!(sites.insertion, sites.geometry);
        assert!(sites.quads, "{fixture}: native quad geometry unavailable");

        let transform = Transform::parse("scaleX(.5)")
            .unwrap()
            .at([100.0, 20.0, 40.0, 12.0], origin("right center").unwrap())
            .unwrap();
        for tag in [6u64, 7u64, 11u64] {
            let mut op = [0u8; 256];
            op[..8].copy_from_slice(&tag.to_ne_bytes());
            op[BOUNDS..BOUNDS + 4].copy_from_slice(&100.0f32.to_ne_bytes());
            op[CLIP..CLIP + 4].copy_from_slice(&93.0f32.to_ne_bytes());
            let original = NativeMatrix {
                rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
                translation: [4.0, 2.0],
            };
            // SAFETY: these bytes reproduce the checked native matrix slot.
            unsafe {
                op.as_mut_ptr()
                    .add(MATRIX)
                    .cast::<NativeMatrix>()
                    .write_unaligned(original)
            };
            let before = op;
            let result = sites.project(tag, original, transform, 2.0);
            if tag == 11 {
                assert!(result.is_none());
                assert_eq!(op, before);
                continue;
            }
            let projected = result.unwrap();
            unsafe {
                op.as_mut_ptr()
                    .add(MATRIX)
                    .cast::<NativeMatrix>()
                    .write_unaligned(projected)
            };
            assert_eq!(op[..MATRIX], before[..MATRIX]);
            assert_eq!(op[MATRIX + 24..], before[MATRIX + 24..]);
            let projected = unsafe { op.as_ptr().add(MATRIX).cast::<NativeMatrix>().read_unaligned() };
            assert_eq!(
                projected,
                NativeMatrix {
                    rotation_scale: [[0.5, 0.0], [0.0, 1.0]],
                    translation: [142.0, 2.0]
                }
            );
        }
    }
}
