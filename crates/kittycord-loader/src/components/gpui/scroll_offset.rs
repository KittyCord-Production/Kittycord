//! GPUI's `Rc<RefCell<Point<Pixels>>>` scroll offset, read and written in place. The `RcBox` is the strong
//! and weak counts, the `RefCell` borrow flag, then the point's x and y.

const STRONG: usize = 0;
const BORROW: usize = 0x10;
const POINT: usize = 0x18;
const X: usize = POINT;
const Y: usize = 0x1c;

/// A live `RcBox<RefCell<Point<Pixels>>>`, read and written only through this handle.
pub(crate) struct ScrollOffset(*mut u8);

impl ScrollOffset {
    /// # Safety
    /// `rc` points at a GPUI scroll offset box that stays live while the handle is used, and the handle is used
    /// only on the GPUI thread that owns it. A fresh allocation of `[usize; 4]` counts as one once `init` ran.
    pub(crate) unsafe fn new(rc: *mut u8) -> ScrollOffset {
        ScrollOffset(rc)
    }

    /// Lays out a fresh box: one strong and one weak count, not borrowed, at the origin.
    pub(crate) fn init(&self) {
        // SAFETY: `new`'s contract makes the box `[usize; 4]` of writable memory.
        unsafe { self.0.cast::<[usize; 4]>().write([1, 1, 0, 0]) };
    }

    pub(crate) fn strong(&self) -> usize {
        // SAFETY: `new`'s contract keeps the box live on this thread.
        unsafe { self.0.add(STRONG).cast::<usize>().read() }
    }

    pub(crate) fn retain(&self) {
        // SAFETY: `new`'s contract keeps the box live on this thread.
        unsafe { self.0.add(STRONG).cast::<usize>().write(self.strong() + 1) };
    }

    pub(crate) fn borrow(&self) -> isize {
        // SAFETY: `new`'s contract keeps the box live on this thread.
        unsafe { self.0.add(BORROW).cast::<isize>().read() }
    }

    pub(crate) fn reset(&self) {
        // SAFETY: `new`'s contract keeps the box live on this thread.
        unsafe { self.0.add(POINT).cast::<[f32; 2]>().write([0.0; 2]) };
    }

    pub(crate) fn y(&self) -> f32 {
        // SAFETY: `new`'s contract keeps the box live on this thread.
        unsafe { self.0.add(Y).cast::<f32>().read() }
    }

    pub(crate) fn x_mut(&mut self) -> &mut f32 {
        // SAFETY: `new`'s contract keeps the box live on this thread, and the borrow is tied to this handle.
        unsafe { &mut *self.0.add(X).cast::<f32>() }
    }

    #[cfg(windows)]
    pub(crate) fn y_mut(&mut self) -> &mut f32 {
        // SAFETY: `new`'s contract keeps the box live on this thread, and the borrow is tied to this handle.
        unsafe { &mut *self.0.add(Y).cast::<f32>() }
    }
}

#[cfg(test)]
mod tests {
    use super::ScrollOffset;

    fn rc_box(strong: usize, weak: usize, borrow: isize, x: f32, y: f32) -> [usize; 4] {
        let point = u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32);
        [strong, weak, borrow as usize, point as usize]
    }

    #[test]
    fn reads_the_counts_the_borrow_flag_and_y_from_their_own_fields() {
        let mut memory = rc_box(2, 1, -1, 12.5, -40.0);
        // SAFETY: `memory` is laid out as the RcBox and outlives the handle.
        let offset = unsafe { ScrollOffset::new(memory.as_mut_ptr().cast()) };
        assert_eq!(offset.strong(), 2);
        assert_eq!(offset.borrow(), -1);
        assert_eq!(offset.y(), -40.0);
    }

    #[test]
    fn retain_adds_one_strong_count_and_leaves_the_rest() {
        let mut memory = rc_box(2, 1, 0, 12.5, -40.0);
        // SAFETY: `memory` is laid out as the RcBox.
        unsafe { ScrollOffset::new(memory.as_mut_ptr().cast()).retain() };
        assert_eq!(memory, rc_box(3, 1, 0, 12.5, -40.0));
    }

    #[test]
    fn reset_zeroes_the_point_and_nothing_else() {
        let mut memory = rc_box(2, 1, 0, 12.5, -40.0);
        // SAFETY: `memory` is laid out as the RcBox.
        unsafe { ScrollOffset::new(memory.as_mut_ptr().cast()).reset() };
        assert_eq!(memory, [2, 1, 0, 0]);
    }

    #[test]
    fn init_lays_out_one_strong_one_weak_unborrowed_at_the_origin() {
        let mut memory = [7usize; 4];
        // SAFETY: `memory` is a writable `[usize; 4]`.
        unsafe { ScrollOffset::new(memory.as_mut_ptr().cast()).init() };
        assert_eq!(memory, [1, 1, 0, 0]);
    }

    #[test]
    fn x_mut_writes_only_x() {
        let mut memory = rc_box(2, 1, 0, 12.5, -40.0);
        // SAFETY: `memory` is laid out as the RcBox and outlives the borrow.
        *unsafe { ScrollOffset::new(memory.as_mut_ptr().cast()) }.x_mut() = -8.0;
        assert_eq!(memory, rc_box(2, 1, 0, -8.0, -40.0));
    }

    #[cfg(windows)]
    #[test]
    fn y_mut_writes_only_y() {
        let mut memory = rc_box(2, 1, 0, 12.5, -40.0);
        // SAFETY: `memory` is laid out as the RcBox and outlives the borrow.
        *unsafe { ScrollOffset::new(memory.as_mut_ptr().cast()) }.y_mut() = -8.0;
        assert_eq!(memory, rc_box(2, 1, 0, 12.5, -8.0));
    }
}
