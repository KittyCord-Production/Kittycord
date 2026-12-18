// Leaked copies of the texts Phoenix keeps as a `&'static str`: element ids, click arguments and asset paths. Phoenix
// keeps the id of an element by pointer and builds an image from a `&'static str`, so these can never be freed. Text
// that is only shown goes to Phoenix as an owned `SharedString` instead. Ids and arguments here are built only from the
// names of installed plugins, settings, extensions and themes. Text from users, messages or the network takes a fixed
// positional id with an owned argument, or a pool of its own. Asset paths have their own pool so neither crowds out the
// other.

use std::sync::OnceLock;

use crate::utils::intern::{Interner, PoolFull};

const MOST_TEXTS: usize = 16_384;
const MOST_TEXT_BYTES: usize = 4 << 20;
const MOST_ASSETS: usize = 4_096;
const MOST_ASSET_BYTES: usize = 4 << 20;
const MOST_PLACEHOLDERS: usize = 256;
const MOST_PLACEHOLDER_BYTES: usize = 32 << 10;

static TEXTS: Interner = Interner::new("gpui ids and arguments", MOST_TEXTS, MOST_TEXT_BYTES);
static ASSETS: Interner = Interner::new("gpui asset paths", MOST_ASSETS, MOST_ASSET_BYTES);
static PLACEHOLDERS: Interner = Interner::new("gpui input placeholders", MOST_PLACEHOLDERS, MOST_PLACEHOLDER_BYTES);

pub fn interned(text: &str) -> Result<&'static str, PoolFull> {
    TEXTS.get(text)
}

pub fn interned_asset(path: &str) -> Result<&'static str, PoolFull> {
    ASSETS.get(path)
}

#[cfg(test)]
pub fn interned_count() -> usize {
    TEXTS.usage().0
}

/// A text input placeholder, which Phoenix keeps by pointer for as long as the field lives.
pub fn interned_placeholder(text: &str) -> Result<&'static str, PoolFull> {
    PLACEHOLDERS.get(text)
}

/// Element ids for a fixed number of places, each leaked once when first used, so ids chosen by position never grow a
/// pool however often they are rendered.
pub struct Places<const N: usize>([OnceLock<&'static str>; N]);

impl<const N: usize> Places<N> {
    pub const fn new() -> Self {
        Self([const { OnceLock::new() }; N])
    }

    /// The id of place `index`, named by `name` the first time it is used. `None` past the last place.
    pub fn get(&self, index: usize, name: impl FnOnce() -> String) -> Option<&'static str> {
        Some(self.0.get(index)?.get_or_init(|| String::leak(name())))
    }
}

#[cfg(test)]
mod tests {
    use super::Places;

    #[test]
    fn a_place_is_named_once_and_the_last_place_ends_the_set() {
        static PLACES: Places<2> = Places::new();
        let first = PLACES.get(1, || "nobody 1".to_owned()).unwrap();
        let again = PLACES
            .get(1, || unreachable!("a named place is not named again"))
            .unwrap();
        assert_eq!(first, "nobody 1");
        assert!(core::ptr::eq(first, again));
        assert_eq!(PLACES.get(2, || "nobody 2".to_owned()), None);
    }
}
