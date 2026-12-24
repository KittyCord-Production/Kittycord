use crate::utils::image::Image;

pub(super) unsafe fn read_shared_text<'a>(
    text: &'a [u8; 24],
    limit: usize,
    image: Option<&'a Image>,
) -> Option<&'a str> {
    // SAFETY: text points to a native SharedString borrowed for the enclosing callback.
    let bytes = unsafe {
        let tag = text[0];
        let text = text.as_ptr();
        match tag {
            1..=23 => std::slice::from_raw_parts(text.add(1), usize::from(tag)),
            tag @ (24 | 25) => {
                let ptr = text.add(8).cast::<*const u8>().read_unaligned();
                let len = text.add(16).cast::<usize>().read_unaligned();
                if ptr.is_null() || !(1..=limit).contains(&len) {
                    return None;
                }
                if tag == 24 {
                    image?.read(ptr as usize, len)?
                } else {
                    std::slice::from_raw_parts(ptr.add(16), len)
                }
            }
            _ => return None,
        }
    };
    std::str::from_utf8(bytes).ok()
}

pub(super) unsafe fn with_id<R>(id: *const u8, image: Option<&Image>, read: impl FnOnce(&str, Option<u64>) -> R) -> R {
    // SAFETY: both Drawable phases agree on the ElementId field. The supported
    // borrowed/owned SharedString variants remain live for this callback.
    unsafe {
        let (at, key) = match id.read() {
            2 => (8, None),
            5 => (16, Some(id.add(8).cast::<u64>().read_unaligned())),
            _ => return read("", None),
        };
        let name = read_shared_text(&*id.add(at).cast::<[u8; 24]>(), 96, image)
            .map(|id| match id {
                "{}-{}" => "mana-node",
                // Member rows with a plate wrap the name and tag in two extra containers.
                id if id.starts_with("mh.")
                    && id.contains(".kmember-list-rows.")
                    && let Some((_, member)) = id.rsplit_once(".kmb-")
                    && matches!(member.split_once('.'), Some((_, "1.0.1" | "2.0.0.0.1"))) =>
                {
                    "member-tag"
                }
                _ => id,
            })
            .filter(|id| {
                id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'{' | b'}' | b'.' | b':'))
            })
            .unwrap_or_default();
        // Tooltip keys are allocated in display order and can be recycled.
        read(name, key.filter(|_| name != "tip-a11y"))
    }
}
