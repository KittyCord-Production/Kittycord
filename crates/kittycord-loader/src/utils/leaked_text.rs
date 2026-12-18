// A copy of a text handed to Phoenix as a pointer and a length inside a closure it owns, freed by the closure's drop.

pub fn leak(text: &str) -> [usize; 2] {
    let text: &mut str = Box::leak(text.into());
    [text.as_ptr() as usize, text.len()]
}

/// # Safety
/// `text` came from `leak` and is freed once.
pub unsafe fn free([text, len]: [usize; 2]) {
    #[cfg(test)]
    FREED.with_borrow_mut(|freed| freed.push([text, len]));
    // SAFETY: `leak` boxed exactly these bytes.
    drop(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(text as *mut u8, len) as *mut str) });
}

#[cfg(test)]
thread_local! {
    static FREED: core::cell::RefCell<Vec<[usize; 2]>> = const { core::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub fn take_freed() -> Vec<[usize; 2]> {
    FREED.take()
}
