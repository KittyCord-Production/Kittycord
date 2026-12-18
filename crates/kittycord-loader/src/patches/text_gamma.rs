use crate::utils::image::Image;

pub fn locate_display_key(image: &Image) -> Result<usize, String> {
    match image.find(b"Avalon.Graphics\\")[..] {
        [key] => Ok(key),
        [] => Err("no Avalon.Graphics key on this build, nothing to patch".to_owned()),
        ref keys => Err(format!("Avalon.Graphics key not unique ({} matches)", keys.len())),
    }
}

// The glyph shader can drop channels of 224 and up at the gamma Phoenix reads when this registry key exists.
pub fn install(image: &Image) -> String {
    let key = match locate_display_key(image) {
        Ok(key) => key,
        Err(e) => return format!("text_gamma: {e}"),
    };
    // SAFETY: `key` is the only copy of the name in read-only data, and one ASCII byte replaces another.
    if unsafe { crate::utils::sys::write_code(key, b"_") } {
        format!("text_gamma: set to the default at {:#x}", key - image.base)
    } else {
        format!("text_gamma: could not patch {:#x}", key - image.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_display_key() {
        use crate::utils::pins::{Address, Pins};
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
            return;
        };
        let mut pins = Pins::open(&image, "text_gamma");
        pins.pin(
            "display_key",
            locate_display_key(&image).ok().map(|key| Address(key - image.base)),
        );
    }
}
