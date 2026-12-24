use std::collections::BTreeSet;
use std::ops::ControlFlow;

use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::Image;
use crate::utils::ops::{Cond, Op};

#[derive(Clone, Copy)]
enum CaptureTag {
    One,
    Nonzero,
}

pub(super) struct PointerHits {
    storage: usize,
    capacity: usize,
    hoverable: usize,
    capture_tag: usize,
    capture_id: usize,
    capture: CaptureTag,
}

impl PointerHits {
    pub(super) fn locate_native(image: &Image, resolver: usize) -> Option<Self> {
        let (start, end) = image
            .function_bounds(resolver)
            .filter(|&(start, _)| start == resolver)?;
        let (hit, window) = if image.arm64 { (1, 3) } else { (2, 4) };
        let field = |value, size| match value {
            Value::Loaded {
                from: Holder::Argument(n),
                offset,
                size: loaded,
            } if n == window && loaded == size => usize::try_from(offset).ok(),
            _ => None,
        };
        let id = Value::Loaded {
            from: Holder::Argument(hit),
            offset: 0,
            size: 8,
        };
        let (mut tags, mut ids, mut capacities) = (Vec::new(), Vec::new(), Vec::new());
        let (mut tested, mut read) = (BTreeSet::new(), BTreeSet::new());
        flow::walk::<()>(image, start, end, |insn, state| {
            if let Op::Load { mem, pair, size: 8, .. } = insn.op {
                read.extend(field(state.load(mem, 0, 8), 8));
                read.extend(pair.and_then(|_| field(state.load(mem, 8, 8), 8)));
            }
            let Some(test) = state.test(insn) else {
                return ControlFlow::Continue(());
            };
            match (test.rhs, test.cond) {
                (Value::Constant(0), Cond::Equal | Cond::NotEqual) => tested.extend(field(test.lhs, 8)),
                (Value::Constant(9), Cond::Below) | (Value::Constant(8), Cond::Above) => {
                    capacities.extend(field(test.lhs, 8).map(|capacity| (insn.at, capacity)));
                }
                _ => {}
            }
            let Op::Branch(target) = insn.op else {
                return ControlFlow::Continue(());
            };
            let tag = match (test.rhs, test.cond, image.arm64) {
                (Value::Constant(1), Cond::NotEqual, false) => field(test.lhs, 4),
                (Value::Constant(0), Cond::Equal, true) => field(test.lhs, 8),
                _ => None,
            };
            tags.extend(tag.map(|tag| (target, tag)));
            if test.cond == Cond::NotEqual {
                let captured = match (test.lhs, test.rhs) {
                    (captured, other) | (other, captured) if other == id => field(captured, 8),
                    _ => None,
                };
                ids.extend(captured.map(|capture_id| (target, capture_id)));
            }
            ControlFlow::Continue(())
        });
        // SmallVec chooses inline data and the stored count until the capacity
        // exceeds eight. For an allocation it uses the stored pointer and length.
        let mut located = BTreeSet::new();
        for &(fallback, capture_tag) in &tags {
            for &(_, capture_id) in ids.iter().filter(|&&(target, _)| target == fallback) {
                for &(_, capacity) in capacities.iter().filter(|&&(at, _)| at >= fallback) {
                    let Some(storage) = capacity.checked_sub(64) else {
                        continue;
                    };
                    if tested.contains(&(capacity + 8)) && read.contains(&storage) && read.contains(&(storage + 8)) {
                        located.insert((storage, capacity, capture_tag, capture_id));
                    }
                }
            }
        }
        let (storage, capacity, capture_tag, capture_id) = located.pop_first().filter(|_| located.is_empty())?;
        Some(Self {
            storage,
            capacity,
            hoverable: capacity + 8,
            capture_tag,
            capture_id,
            capture: if image.arm64 {
                CaptureTag::Nonzero
            } else {
                CaptureTag::One
            },
        })
    }

    #[cfg(test)]
    pub(super) fn assert_hit_order(&self) {
        let mut window = vec![0u8; self.hoverable.max(self.capture_id) + size_of::<usize>()];
        let write = |window: &mut [u8], offset, value: usize| {
            window[offset..offset + size_of::<usize>()].copy_from_slice(&value.to_ne_bytes());
        };
        let collects = |window: &[u8]| {
            // SAFETY: the test populates every field read by the native layout.
            unsafe { self.hovered_ids(window.as_ptr() as usize).collect::<Vec<_>>() }
        };
        assert!(collects(&window).is_empty());

        for (index, id) in [17, 41, 23].into_iter().enumerate() {
            write(&mut window, self.storage + index * size_of::<usize>(), id);
        }
        write(&mut window, self.capacity, 3);
        write(&mut window, self.hoverable, 2);
        assert_eq!(collects(&window), [17, 41]);
        write(&mut window, self.capture_tag, 1);
        write(&mut window, self.capture_id, 121);
        assert_eq!(collects(&window), [121, 17, 41]);

        let heap = [51usize, 47, 109, 22, 34, 5, 9, 10, 42];
        write(&mut window, self.storage, heap.as_ptr() as usize);
        write(&mut window, self.storage + size_of::<usize>(), heap.len());
        write(&mut window, self.capacity, heap.len());
        assert_eq!(collects(&window), [121, 51, 47]);
        let is_hovered = |id: usize| {
            // SAFETY: Hitbox starts with its id and the query only reads that field.
            unsafe { self.is_hovered(window.as_ptr() as usize, &id as *const _ as usize) }
        };
        assert!(is_hovered(121));
        assert!(is_hovered(47));
        assert!(!is_hovered(109));
    }

    pub(super) unsafe fn is_hovered(&self, window: usize, hit: usize) -> bool {
        if window == 0 || hit == 0 {
            return false;
        }
        // SAFETY: the resolver supplies a live Window and Hitbox. The locator
        // proved the capture slot and SmallVec layout from the host lookup.
        unsafe {
            let id = (hit as *const usize).read_unaligned();
            self.hovered_ids(window).any(|candidate| candidate == id)
        }
    }

    pub(super) unsafe fn hovered_ids(&self, window: usize) -> impl Iterator<Item = usize> {
        let window = window as *const u8;
        // SAFETY: the caller supplies the live Window for the duration of the
        // returned iterator. The locator proved the SmallVec and capture slot.
        unsafe {
            let read = |offset| window.add(offset).cast::<usize>().read_unaligned();
            let captured = match self.capture {
                CaptureTag::One => window.add(self.capture_tag).cast::<u32>().read_unaligned() == 1,
                CaptureTag::Nonzero => read(self.capture_tag) != 0,
            }
            .then(|| read(self.capture_id));
            let capacity = read(self.capacity);
            let (ids, length) = if capacity <= 8 {
                (window.add(self.storage).cast::<usize>(), capacity)
            } else {
                (read(self.storage) as *const usize, read(self.storage + 8))
            };
            let prefix = read(self.hoverable).min(length);
            let prefix = if !ids.is_null() && length <= capacity && prefix <= 4096 {
                prefix
            } else {
                0
            };
            captured
                .into_iter()
                .chain((0..prefix).map(move |index| ids.add(index).read_unaligned()))
        }
    }
}
