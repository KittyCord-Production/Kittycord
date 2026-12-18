use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

/// The pool holds its most texts or bytes, so a new text was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolFull;

pub struct Interner {
    name: &'static str,
    most_texts: usize,
    most_bytes: usize,
    interned: Mutex<Interned>,
    full_logged: AtomicBool,
}

struct Interned {
    texts: Option<HashSet<&'static str>>,
    bytes: usize,
}

impl Interner {
    pub const fn new(name: &'static str, most_texts: usize, most_bytes: usize) -> Interner {
        Interner {
            name,
            most_texts,
            most_bytes,
            interned: Mutex::new(Interned { texts: None, bytes: 0 }),
            full_logged: AtomicBool::new(false),
        }
    }

    /// The one leaked copy of `text`, or `PoolFull` once the pool holds its most texts or bytes. The first refusal
    /// is logged.
    pub fn get(&self, text: &str) -> Result<&'static str, PoolFull> {
        let interned = self.get_quiet(text);
        if interned.is_err() && !self.full_logged.swap(true, Ordering::Relaxed) {
            crate::log(&format!(
                "intern: the {} are full ({} texts or {} bytes), a new {} byte one is left out",
                self.name,
                self.most_texts,
                self.most_bytes,
                text.len()
            ));
        }
        interned
    }

    fn get_quiet(&self, text: &str) -> Result<&'static str, PoolFull> {
        let mut interned = self.interned.lock().unwrap_or_else(PoisonError::into_inner);
        let Interned { texts, bytes } = &mut *interned;
        let texts = texts.get_or_insert_default();
        if let Some(&known) = texts.get(text) {
            return Ok(known);
        }
        if texts.len() >= self.most_texts || *bytes + text.len() > self.most_bytes {
            return Err(PoolFull);
        }
        let leaked: &'static str = Box::leak(text.into());
        texts.insert(leaked);
        *bytes += text.len();
        Ok(leaked)
    }

    #[cfg(test)]
    pub(crate) fn usage(&self) -> (usize, usize) {
        let interned = self.interned.lock().unwrap_or_else(PoisonError::into_inner);
        (interned.texts.as_ref().map_or(0, HashSet::len), interned.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::{Interner, PoolFull};

    #[test]
    fn returns_one_copy_per_text() {
        let interner = Interner::new("nobody texts", 4, 64);
        let first = interner.get("nobody").unwrap();
        let again = interner.get(&String::from("nobody")).unwrap();
        assert_eq!(first, "nobody");
        assert_eq!(first.as_ptr(), again.as_ptr());
        assert_eq!(interner.usage(), (1, 6));
    }

    #[test]
    fn stays_under_the_text_cap_for_100000_distinct_texts() {
        let interner = Interner::new("nobody texts", 256, 1 << 20);
        let refused = (0..100_000)
            .filter(|index| interner.get(&format!("edited message {index}")) == Err(PoolFull))
            .count();
        assert_eq!(interner.usage().0, 256);
        assert_eq!(refused, 100_000 - 256);
    }

    #[test]
    fn stays_under_the_byte_cap() {
        let interner = Interner::new("nobody texts", 100, 10);
        assert_eq!(interner.get("12345"), Ok("12345"));
        assert_eq!(interner.get("123456"), Err(PoolFull));
        assert_eq!(interner.get("67890"), Ok("67890"));
        assert_eq!(interner.get("x"), Err(PoolFull));
        assert_eq!(interner.usage(), (2, 10));
    }

    #[test]
    fn a_full_pool_refuses_new_texts_and_keeps_every_known_id_and_arg() {
        let interner = Interner::new("nobody texts", 64, 1 << 20);
        let fixed = [
            "chat_button\x1fFavGifs\x1fopen",
            "settings-reset",
            "plugins.ShowMeYourName.enabled",
        ];
        let known = fixed.map(|text| interner.get(text).unwrap());
        let flooded = (0..100_000)
            .filter_map(|index| interner.get(&format!("https://cdn.example.invalid/{index}.png")).ok())
            .count();
        assert_eq!(flooded, 64 - fixed.len());
        assert_eq!(interner.get("message_accessory\x1fnobody\x1fnew\x1f1"), Err(PoolFull));
        for (text, known) in fixed.iter().zip(known) {
            assert_eq!(interner.get(text).map(str::as_ptr), Ok(known.as_ptr()));
        }
    }
}
