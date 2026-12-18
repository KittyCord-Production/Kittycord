use std::alloc::Layout;
use std::ptr::NonNull;

use super::template::Template;

type Allocate = unsafe extern "C-unwind" fn(size: usize, align: usize) -> *mut u8;
type Deallocate = unsafe extern "C-unwind" fn(ptr: *mut u8, size: usize, align: usize);

#[derive(Clone, Copy)]
pub(super) struct HostAllocator {
    pub(super) allocate: Allocate,
    pub(super) deallocate: Deallocate,
}

// The validated host targets use this order in Rust Vec and String.
#[repr(C)]
struct NativeVec<T> {
    capacity: usize,
    ptr: *mut T,
    len: usize,
}

impl<T> NativeVec<T> {
    fn empty() -> Self {
        Self {
            capacity: 0,
            ptr: NonNull::<T>::dangling().as_ptr(),
            len: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.capacity == 0 && self.len == 0
    }

    fn is_single(&self) -> bool {
        self.capacity == 1 && self.len == 1 && self.ptr.is_aligned() && !self.ptr.is_null()
    }
}

type Track = [u64; 2];
type LineNames = NativeVec<NativeVec<u8>>;

#[repr(C)]
struct NativeRepeat {
    tracks: NativeVec<Track>,
    line_names: NativeVec<LineNames>,
    count_tag: u16,
    count: u16,
}

const REPEAT_COUNT: u16 = 2;
const _: () = assert!(size_of::<NativeRepeat>() == super::REPETITION_SIZE as usize);
const _: () = assert!(size_of::<Track>() == super::TRACK_SIZE as usize);

struct Pending<'a> {
    allocator: &'a HostAllocator,
    buffers: Vec<(NonNull<u8>, Layout)>,
}

impl Pending<'_> {
    fn copy<T: Copy>(&mut self, values: &[T]) -> Option<NativeVec<T>> {
        let vector = self.allocate::<T>(values.len())?;
        if !values.is_empty() {
            // SAFETY: the allocation has space for the entire input and no aliases.
            unsafe { vector.ptr.copy_from_nonoverlapping(values.as_ptr(), values.len()) };
        }
        Some(vector)
    }

    fn allocate<T>(&mut self, count: usize) -> Option<NativeVec<T>> {
        if count == 0 {
            return Some(NativeVec::empty());
        }
        let layout = Layout::array::<T>(count).ok()?;
        self.buffers.try_reserve(1).ok()?;
        // SAFETY: both functions use the host allocator and layout convention.
        let ptr = NonNull::new(unsafe { (self.allocator.allocate)(layout.size(), layout.align()) })?;
        self.buffers.push((ptr, layout));
        Some(NativeVec {
            capacity: count,
            ptr: ptr.cast().as_ptr(),
            len: count,
        })
    }

    fn names(&mut self, lines: &[Vec<String>]) -> Option<NativeVec<LineNames>> {
        if lines.iter().all(Vec::is_empty) {
            return Some(NativeVec::empty());
        }
        let result = self.allocate::<LineNames>(lines.len())?;
        for (line_index, names) in lines.iter().enumerate() {
            let line = self.allocate::<NativeVec<u8>>(names.len())?;
            for (index, name) in names.iter().enumerate() {
                let string = self.copy(name.as_bytes())?;
                // SAFETY: index addresses an owned, uninitialized String slot.
                unsafe { line.ptr.add(index).write(string) };
            }
            // SAFETY: line_index addresses an owned, uninitialized line slot.
            unsafe { result.ptr.add(line_index).write(line) };
        }
        Some(result)
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        for (ptr, layout) in self.buffers.drain(..).rev() {
            // SAFETY: each pending allocation came from this allocator with this layout.
            unsafe { (self.allocator.deallocate)(ptr.as_ptr(), layout.size(), layout.align()) };
        }
    }
}

/// Replaces an empty or uniform grid template made by Discord.
///
/// # Safety
/// output must be the live native constructor's result. The caller must still
/// own it exclusively and allocator must be the pair used by the constructor.
pub(super) unsafe fn replace(
    output: *mut u8,
    allocator: &HostAllocator,
    template: &Template,
    rem_size: f32,
    scale: f32,
) -> Option<()> {
    // SAFETY: the caller supplies the initialized native vector header.
    let outer = unsafe { output.cast::<NativeVec<NativeRepeat>>().as_mut()? };
    let old = if outer.is_empty() {
        None
    } else if outer.is_single() {
        // SAFETY: the native converter emits a single repeat for an explicit template.
        let repeat = unsafe { &*outer.ptr };
        if repeat.count_tag != REPEAT_COUNT || !repeat.tracks.is_single() || !repeat.line_names.is_empty() {
            return None;
        }
        Some((outer.ptr, repeat.tracks.ptr))
    } else {
        return None;
    };

    let tracks = template.tracks(rem_size, scale)?;
    let mut pending = Pending {
        allocator,
        buffers: Vec::new(),
    };
    let replacement = if tracks.is_empty() {
        NativeVec::empty()
    } else {
        let component = pending.allocate::<NativeRepeat>(1)?;
        let sizes = pending.copy(&tracks)?;
        let line_names = pending.names(template.lines())?;
        // SAFETY: component owns one uninitialized repeat slot.
        unsafe {
            component.ptr.write(NativeRepeat {
                tracks: sizes,
                line_names,
                count_tag: REPEAT_COUNT,
                count: 1,
            })
        };
        component
    };

    *outer = replacement;
    pending.buffers.clear();
    if let Some((component, sizes)) = old {
        // SAFETY: both old allocations came from this allocator. The old track
        // contains only numeric lengths and the old name list is empty.
        unsafe {
            (allocator.deallocate)(sizes.cast(), size_of::<Track>(), align_of::<Track>());
            (allocator.deallocate)(component.cast(), size_of::<NativeRepeat>(), align_of::<NativeRepeat>());
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, ptr, slice};

    use super::*;

    #[derive(Default)]
    struct AllocatorState {
        remaining: usize,
        live: BTreeMap<usize, Layout>,
    }

    thread_local! {
        static HEAP: RefCell<AllocatorState> = RefCell::default();
    }

    unsafe extern "C-unwind" fn allocate(size: usize, align: usize) -> *mut u8 {
        HEAP.with_borrow_mut(|heap| {
            let Some(remaining) = heap.remaining.checked_sub(1) else {
                return ptr::null_mut();
            };
            heap.remaining = remaining;
            let layout = Layout::from_size_align(size, align).unwrap();
            // SAFETY: layout describes a nonempty allocation for this fixture.
            let p = unsafe { std::alloc::alloc(layout) };
            assert!(!p.is_null());
            assert!(heap.live.insert(p as usize, layout).is_none());
            p
        })
    }

    unsafe extern "C-unwind" fn deallocate(p: *mut u8, size: usize, align: usize) {
        let layout = Layout::from_size_align(size, align).unwrap();
        HEAP.with_borrow_mut(|heap| assert_eq!(heap.live.remove(&(p as usize)), Some(layout)));
        // SAFETY: the checked ledger records ownership and the original layout.
        unsafe { std::alloc::dealloc(p, layout) };
    }

    const ALLOCATOR: HostAllocator = HostAllocator { allocate, deallocate };

    unsafe fn native_repeat() -> NativeVec<NativeRepeat> {
        let mut pending = Pending {
            allocator: &ALLOCATOR,
            buffers: Vec::new(),
        };
        let outer = pending.allocate::<NativeRepeat>(1).unwrap();
        let tracks = pending.copy(&[[1, 0x3f80_0000_0000_0013]]).unwrap();
        // SAFETY: the outer buffer contains one uninitialized repeat slot.
        unsafe {
            outer.ptr.write(NativeRepeat {
                tracks,
                line_names: NativeVec::empty(),
                count_tag: REPEAT_COUNT,
                count: 1,
            })
        };
        pending.buffers.clear();
        outer
    }

    unsafe fn free<T>(value: NativeVec<T>) {
        if value.capacity != 0 {
            let layout = Layout::array::<T>(value.capacity).unwrap();
            // SAFETY: these test vectors represent owned allocations from ALLOCATOR.
            unsafe { deallocate(value.ptr.cast(), layout.size(), layout.align()) };
        }
    }

    #[test]
    fn surface_grid_storage_keeps_native_ownership_on_success_and_allocation_failure() {
        let authored = Template::parse("[start] min-content [guildsEnd] 12px 1fr [end]").unwrap();
        let output = |outer: &mut NativeVec<NativeRepeat>| ptr::from_mut(outer).cast::<u8>();
        // One repeat, one track buffer, one outer name vector, and a vector and string
        // allocation for each of the three nonempty line name lists.
        for available in 0..=9 {
            HEAP.with_borrow_mut(|heap| heap.remaining = 2);
            // SAFETY: the test controls the owned repeat and its allocator.
            let mut native = unsafe { native_repeat() };
            let old_track = unsafe { (*native.ptr).tracks.ptr };
            HEAP.with_borrow_mut(|heap| heap.remaining = available);
            let result = unsafe { replace(output(&mut native), &ALLOCATOR, &authored, 16.0, 2.0) };
            assert_eq!(result.is_some(), available == 9);
            // SAFETY: this test models the host reading and dropping the result.
            unsafe {
                let repeat = native.ptr.read();
                if result.is_some() {
                    assert_ne!(repeat.tracks.ptr, old_track);
                    let tracks = slice::from_raw_parts(repeat.tracks.ptr, repeat.tracks.len);
                    assert_eq!(tracks, authored.tracks(16.0, 2.0).unwrap());
                    for (index, expected) in authored.lines().iter().enumerate() {
                        let names = repeat.line_names.ptr.add(index).read();
                        let strings = slice::from_raw_parts(names.ptr, names.len);
                        assert_eq!(strings.len(), expected.len());
                        for (name, expected) in strings.iter().zip(expected) {
                            assert_eq!(slice::from_raw_parts(name.ptr, name.len), expected.as_bytes());
                        }
                        for index in 0..names.len {
                            free(names.ptr.add(index).read());
                        }
                        free(names);
                    }
                    free(repeat.line_names);
                } else {
                    assert_eq!(repeat.tracks.ptr, old_track);
                    assert!(repeat.line_names.is_empty());
                }
                free(repeat.tracks);
                free(native);
            }
            HEAP.with_borrow(|heap| assert!(heap.live.is_empty()));
        }

        HEAP.with_borrow_mut(|heap| heap.remaining = 2);
        let mut blank = NativeVec::<NativeRepeat>::empty();
        let unnamed = Template::parse("10px 1fr").unwrap();
        // SAFETY: blank starts as a native empty vector and uses the same allocator.
        unsafe { replace(output(&mut blank), &ALLOCATOR, &unnamed, 16.0, 2.0) }.unwrap();
        unsafe {
            let repeat = blank.ptr.read();
            assert_eq!(repeat.tracks.len, 2);
            assert!(repeat.line_names.is_empty());
            free(repeat.tracks);
            free(blank);
        }
        HEAP.with_borrow(|heap| assert!(heap.live.is_empty()));

        HEAP.with_borrow_mut(|heap| heap.remaining = 2);
        // SAFETY: this case gives ownership of a native repeat to the empty template.
        let mut native = unsafe { native_repeat() };
        let none = Template::parse("none").unwrap();
        unsafe { replace(output(&mut native), &ALLOCATOR, &none, 16.0, 2.0) }.unwrap();
        assert!(native.is_empty());
        HEAP.with_borrow(|heap| assert!(heap.live.is_empty()));
    }
}
