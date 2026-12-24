pub mod datastore;
pub(crate) mod fetch;
pub mod gateway;
pub mod local_net;
mod read_states;
pub mod rest;
pub mod settings_model;
pub mod sql;
pub mod state;
pub mod styles;
pub(crate) mod theme_options;
pub mod users;

/// GPUI's `SharedString`. A tag below `STATIC_TAG` is the length of text stored inline, `STATIC_TAG` marks a
/// `&'static str` and `ARC_TAG` an `Arc<str>`.
#[repr(C)]
pub struct SharedString {
    tag: u64,
    ptr: *const u8,
    len: usize,
}

/// Why `SharedString::bytes_at` refused to read the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedStringRefusal {
    UnknownTag,
    NullPointer,
    TooLong { len: usize },
}

pub(crate) const STATIC_TAG: u8 = 0x18;
pub const ARC_TAG: u8 = 0x19;
const INLINE_TEXT: usize = 1;
const TEXT_PTR: usize = core::mem::offset_of!(SharedString, ptr);
const TEXT_LEN: usize = core::mem::offset_of!(SharedString, len);
const ARC_DATA: usize = 0x10;

impl SharedString {
    pub fn new(text: &'static str) -> SharedString {
        SharedString {
            tag: STATIC_TAG.into(),
            ptr: text.as_ptr(),
            len: text.len(),
        }
    }

    /// Text that is freed with the `SharedString`, for what changes too often to leak. Hand it to Phoenix once, a
    /// copy of it is a second owner. Empty when Phoenix's allocator gives no memory.
    #[must_use]
    pub fn owned(text: &str) -> SharedString {
        SharedString::try_owned(text).unwrap_or_else(|| SharedString::new(""))
    }

    /// `owned`, or `None` when text too long to keep inline finds no memory in Phoenix's allocator.
    #[must_use]
    pub fn try_owned(text: &str) -> Option<SharedString> {
        let mut string = SharedString::new("");
        let at = (&raw mut string).cast::<u8>();
        // SAFETY: short text goes inline after its length, the rest into an `Arc<str>` from Phoenix's allocator,
        // which frees it.
        unsafe {
            if text.len() < usize::from(STATIC_TAG) {
                at.write(text.len() as u8);
                at.add(INLINE_TEXT).copy_from_nonoverlapping(text.as_ptr(), text.len());
                return Some(string);
            }
            let arc = crate::components::gpui::allocate(8, (ARC_DATA + text.len()).next_multiple_of(8));
            if arc.is_null() {
                return None;
            }
            arc.cast::<[usize; 2]>().write([1, 1]);
            arc.add(ARC_DATA).copy_from_nonoverlapping(text.as_ptr(), text.len());
            at.write(ARC_TAG);
            at.add(TEXT_PTR).cast::<*const u8>().write(arc);
            at.add(TEXT_LEN).cast::<usize>().write(text.len());
        }
        Some(string)
    }

    /// The words of a second owner of the `SharedString` whose words are `words`, for a field Phoenix drops on its
    /// own. Inline and static text is copied as is, an `Arc<str>` gets one more strong count. `None` for an unknown
    /// tag, and then nothing changes.
    ///
    /// # Safety
    /// `words` are the words of a live `SharedString`.
    pub unsafe fn second_owner(words: [usize; 3]) -> Option<[usize; 3]> {
        match words[0] as u8 {
            0..=STATIC_TAG => Some(words),
            ARC_TAG => {
                // SAFETY: a live `Arc<str>` starts with its strong count, and the caller keeps it alive while we add one.
                unsafe { core::sync::atomic::AtomicUsize::from_ptr(words[1] as *mut usize) }
                    .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                Some(words)
            }
            _ => None,
        }
    }

    /// Gives up the owner whose words are `words` after Phoenix cloned it. With no other owner the text leaks.
    ///
    /// # Safety
    /// `words` are the words of a live `SharedString` that nothing drops later.
    pub unsafe fn release_copy(words: [usize; 3]) {
        if words[0] as u8 == ARC_TAG {
            // SAFETY: a live `Arc<str>` starts with its strong count.
            unsafe { core::sync::atomic::AtomicUsize::from_ptr(words[1] as *mut usize) }
                .fetch_sub(1, core::sync::atomic::Ordering::Release);
        }
    }

    /// The bytes of the `SharedString` at `at`, refused for an unknown tag, a null pointer or text longer than
    /// `max_len`. No slice is built before the length passes.
    ///
    /// # Safety
    /// `at` points at a live `SharedString` whose text outlives `'a`.
    pub unsafe fn bytes_at<'a>(at: *const u8, max_len: usize) -> Result<&'a [u8], SharedStringRefusal> {
        let tag = at.read();
        let (ptr, len) = match tag {
            0..STATIC_TAG => (at.add(INLINE_TEXT), usize::from(tag)),
            STATIC_TAG => Self::text_ref(at),
            ARC_TAG => match Self::text_ref(at) {
                (arc, _) if arc.is_null() => return Err(SharedStringRefusal::NullPointer),
                (arc, len) => (arc.add(ARC_DATA), len),
            },
            _ => return Err(SharedStringRefusal::UnknownTag),
        };
        if ptr.is_null() {
            return Err(SharedStringRefusal::NullPointer);
        }
        if len > max_len {
            return Err(SharedStringRefusal::TooLong { len });
        }
        Ok(std::slice::from_raw_parts(ptr, len))
    }

    unsafe fn text_ref(at: *const u8) -> (*const u8, usize) {
        (
            at.add(TEXT_PTR).cast::<*const u8>().read_unaligned(),
            at.add(TEXT_LEN).cast::<usize>().read_unaligned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{SharedString, SharedStringRefusal};

    fn shared(tag: u8, ptr: *const u8, len: usize) -> [u8; 0x18] {
        let mut memory = [0u8; 0x18];
        memory[0] = tag;
        memory[8..0x10].copy_from_slice(&(ptr as usize).to_le_bytes());
        memory[0x10..].copy_from_slice(&len.to_le_bytes());
        memory
    }

    #[test]
    fn reads_inline_text_by_the_length_in_its_tag() {
        let mut memory = [0u8; 0x18];
        memory[0] = 5;
        memory[1..6].copy_from_slice(b"Reply");
        memory[6..].fill(b'x');
        // SAFETY: `memory` is laid out as a SharedString and holds its own text.
        assert_eq!(
            unsafe { SharedString::bytes_at(memory.as_ptr(), 256) },
            Ok(&b"Reply"[..])
        );
    }

    #[test]
    fn reads_inline_text_without_touching_the_pointer_fields() {
        let mut memory = shared(3, usize::MAX as *const u8, usize::MAX);
        memory[1..4].copy_from_slice(b"Pin");
        // SAFETY: `memory` is laid out as a SharedString and holds its own text.
        assert_eq!(unsafe { SharedString::bytes_at(memory.as_ptr(), 256) }, Ok(&b"Pin"[..]));
    }

    #[test]
    fn refuses_a_length_over_the_cap_without_building_a_slice() {
        let text = [b'a'; 257];
        for len in [257, usize::MAX] {
            let memory = shared(0x18, text.as_ptr(), len);
            // SAFETY: `memory` is laid out as a SharedString, and its pointer is never followed past the cap.
            assert_eq!(
                unsafe { SharedString::bytes_at(memory.as_ptr(), 256) },
                Err(SharedStringRefusal::TooLong { len })
            );
        }
    }

    #[test]
    fn takes_a_length_exactly_at_the_cap() {
        let text = [b'a'; 256];
        let memory = shared(0x18, text.as_ptr(), 256);
        // SAFETY: `memory` is laid out as a SharedString pointing at `text`.
        assert_eq!(unsafe { SharedString::bytes_at(memory.as_ptr(), 256) }, Ok(&text[..]));
    }

    #[test]
    fn reads_a_static_str_through_its_pointer() {
        let text = b"Copy Message ID";
        let memory = shared(0x18, text.as_ptr(), 4);
        // SAFETY: `memory` is laid out as a SharedString pointing into `text`.
        assert_eq!(
            unsafe { SharedString::bytes_at(memory.as_ptr(), 256) },
            Ok(&b"Copy"[..])
        );
    }

    #[test]
    fn a_second_owner_of_an_arc_str_counts_once_more() {
        let mut arc = [1usize, 1, 0];
        let words = [0x19, arc.as_mut_ptr() as usize, 6];
        // SAFETY: `arc` is laid out as a live ArcInner with one strong count.
        assert_eq!(unsafe { SharedString::second_owner(words) }, Some(words));
        assert_eq!(arc[..2], [2, 1]);
        let fixed = [0x18, 0x1000, 6];
        // SAFETY: static and inline text holds no count, an unknown tag is refused before it is read.
        unsafe {
            assert_eq!(SharedString::second_owner(fixed), Some(fixed));
            assert_eq!(SharedString::second_owner([6, 0, 0]), Some([6, 0, 0]));
            assert_eq!(SharedString::second_owner([0xff, 0, 0]), None);
        }
    }

    #[test]
    fn reads_an_arc_str_after_its_two_counts() {
        let mut arc = [0u8; 0x10 + 6];
        arc[..0x10].fill(0xAA);
        arc[0x10..].copy_from_slice(b"nobody");
        let memory = shared(0x19, arc.as_ptr(), 6);
        // SAFETY: `memory` is laid out as a SharedString pointing at `arc`, laid out as an ArcInner<str>.
        assert_eq!(
            unsafe { SharedString::bytes_at(memory.as_ptr(), 256) },
            Ok(&b"nobody"[..])
        );
    }

    #[test]
    fn refuses_an_unknown_tag_and_null_pointers_by_name() {
        let text = b"Report";
        for (memory, refusal) in [
            (shared(0x1a, text.as_ptr(), 6), SharedStringRefusal::UnknownTag),
            (shared(0x18, core::ptr::null(), 6), SharedStringRefusal::NullPointer),
            (shared(0x19, core::ptr::null(), 6), SharedStringRefusal::NullPointer),
        ] {
            // SAFETY: `memory` is laid out as a SharedString, and no pointer is followed for these tags.
            assert_eq!(unsafe { SharedString::bytes_at(memory.as_ptr(), 256) }, Err(refusal));
        }
    }

    #[test]
    fn new_writes_the_static_tag_pointer_and_length() {
        let text = "Close";
        let string = SharedString::new(text);
        // SAFETY: `string` is a SharedString over a `&'static str`.
        let bytes = unsafe { SharedString::bytes_at((&raw const string).cast(), 256) };
        assert_eq!(bytes, Ok(&b"Close"[..]));
        assert_eq!(bytes.map(<[u8]>::as_ptr), Ok(text.as_ptr()));
    }

    #[test]
    fn short_owned_text_is_stored_inline() {
        for text in ["", "3m", "twenty-three bytes here"] {
            let owned = SharedString::owned(text);
            // SAFETY: `owned` outlives the bytes read from it.
            let bytes = unsafe { SharedString::bytes_at((&raw const owned).cast(), 64) };
            assert_eq!(bytes, Ok(text.as_bytes()));
        }
    }
}
