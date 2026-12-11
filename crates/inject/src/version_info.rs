//! A Windows executable's version from its `VS_VERSIONINFO` resource, shared
//! by the launcher and `crates/runtime-desktop` (which includes this file).
//!
//! The `FileVersion` string wins over `VS_FIXEDFILEINFO`, whose four parts are
//! 16 bits each: Discord 2.0.100825 reads 2.0.35289.0 there, like macOS's
//! `CFBundleVersion` and Linux's install marker never do. The fixed version
//! is the fallback when neither string parses. The block is untrusted, so a
//! malformed one reads as `None`, never a panic.

/// The magic `VS_FIXEDFILEINFO` starts with.
const FIXED_SIGNATURE: u32 = 0xFEEF_04BD;

/// `exe`'s version, from the block `GetFileVersionInfoW` copies out of its
/// version resource.
#[cfg(windows)]
pub fn of(exe: &std::path::Path) -> Option<Vec<u32>> {
   use std::{
      ffi::c_void,
      os::windows::ffi::OsStrExt as _,
      ptr,
   };

   #[link(name = "version")]
   unsafe extern "system" {
      fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32;
      fn GetFileVersionInfoW(name: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
   }

   let name = exe
      .as_os_str()
      .encode_wide()
      .chain([0])
      .collect::<Vec<u16>>();
   // SAFETY: `name` is a NUL-terminated path, and a null handle is allowed.
   let size = unsafe { GetFileVersionInfoSizeW(name.as_ptr(), ptr::null_mut()) };
   if size == 0 {
      return None;
   }
   let mut data = vec![0u8; usize::try_from(size).ok()?];
   // SAFETY: `data` holds the `size` bytes the call may write.
   if unsafe { GetFileVersionInfoW(name.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
      return None;
   }
   parse(&data)
}

/// The version a `VS_VERSIONINFO` block names: its `FileVersion` string,
/// else its `ProductVersion` string, else the fixed file version.
pub fn parse(block: &[u8]) -> Option<Vec<u32>> {
   let root = Node::read(block)?;
   if !root.is("VS_VERSION_INFO") {
      return None;
   }
   let strings = children(root.children)
      .filter(|info| info.is("StringFileInfo"))
      .flat_map(|info| children(info.children))
      .flat_map(|table| children(table.children))
      .collect::<Vec<_>>();
   ["FileVersion", "ProductVersion"]
      .into_iter()
      .find_map(|key| {
         strings
            .iter()
            .filter(|string| string.is(key))
            .find_map(|string| dotted(&string.text()))
      })
      .or_else(|| fixed(root.value))
}

/// Joins a version's parts with dots, as the pins in `web/discord.json` are
/// written.
pub fn display(version: &[u32]) -> String {
   version
      .iter()
      .map(u32::to_string)
      .collect::<Vec<_>>()
      .join(".")
}

/// The leading dotted number of a version string, so `10.0.22621.1
/// (WinBuild.160101.0800)` reads 10.0.22621.1. `None` when it has a part that
/// is not a plain number.
fn dotted(text: &str) -> Option<Vec<u32>> {
   text
      .split_whitespace()
      .next()?
      .split('.')
      .map(|part| {
         if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
         }
         part.parse().ok()
      })
      .collect()
}

/// `VS_FIXEDFILEINFO`'s file version: signature, struct version, then the
/// high and low words.
fn fixed(value: &[u8]) -> Option<Vec<u32>> {
   if dword(value, 0)? != FIXED_SIGNATURE {
      return None;
   }
   let (high, low) = (dword(value, 8)?, dword(value, 12)?);
   Some(vec![high >> 16, high & 0xFFFF, low >> 16, low & 0xFFFF])
}

/// One `VS_VERSIONINFO`, `StringFileInfo`, `StringTable` or `String` node:
/// its length, value length and type words, a NUL-terminated UTF-16 key, then
/// the value and the children, each 32-bit aligned from the node's start.
struct Node<'a> {
   /// The whole node, as long as its length word says.
   bytes:    &'a [u8],
   /// The key's UTF-16LE bytes, without the NUL.
   key:      &'a [u8],
   /// Where the value starts.
   value_at: usize,
   value:    &'a [u8],
   children: &'a [u8],
}

impl<'a> Node<'a> {
   fn read(bytes: &'a [u8]) -> Option<Self> {
      let len = usize::from(word(bytes, 0)?);
      let value_len = usize::from(word(bytes, 2)?);
      let text = word(bytes, 4)? == 1;
      let bytes = bytes.get(..len)?;
      let key_end = (6..len).step_by(2).find(|&at| word(bytes, at) == Some(0))?;
      let value_at = align(key_end + 2).min(len);
      // A text value's length counts UTF-16 units, though some writers count
      // bytes, so it is clamped to the node.
      let value_bytes = if text { value_len * 2 } else { value_len };
      let value_end = value_at.saturating_add(value_bytes).min(len);
      Some(Self {
         bytes,
         key: &bytes[6..key_end],
         value_at,
         value: &bytes[value_at..value_end],
         children: &bytes[align(value_end).min(len)..],
      })
   }

   fn is(&self, key: &str) -> bool {
      self.key.len() == key.len() * 2
         && self
            .key
            .as_chunks::<2>()
            .0
            .iter()
            .zip(key.bytes())
            .all(|(unit, byte)| unit[1] == 0 && unit[0].eq_ignore_ascii_case(&byte))
   }

   /// A `String` node's text, up to its NUL or the node's end. Its value
   /// length is not trusted to find the end.
   fn text(&self) -> String {
      let units = self.bytes[self.value_at..]
         .as_chunks::<2>()
         .0
         .iter()
         .map(|&unit| u16::from_le_bytes(unit))
         .take_while(|&unit| unit != 0)
         .collect::<Vec<_>>();
      String::from_utf16_lossy(&units)
   }
}

/// The nodes packed in `bytes`, each starting 32-bit aligned. Stops at the
/// first one that does not read.
fn children(mut bytes: &[u8]) -> impl Iterator<Item = Node<'_>> {
   std::iter::from_fn(move || {
      let node = Node::read(bytes)?;
      bytes = bytes.get(align(node.bytes.len())..).unwrap_or_default();
      Some(node)
   })
}

const fn align(at: usize) -> usize {
   at.next_multiple_of(4)
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
   let bytes = bytes.get(at..at.checked_add(2)?)?;
   Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn dword(bytes: &[u8], at: usize) -> Option<u32> {
   let bytes = bytes.get(at..at.checked_add(4)?)?;
   Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
   use super::*;

   /// `DiscordDevelopment.exe` 2.0.100825's version resource, whose fixed
   /// version wraps to 2.0.35289.0.
   const DEV_100825: &[u8] = include_bytes!("../testdata/version-2.0.100825.bin");
   /// `Discord.exe` 0.1.0.2498's, the same both ways.
   const BUILD_2498: &[u8] = include_bytes!("../testdata/version-0.1.0.2498.bin");

   fn utf16(text: &str) -> Vec<u8> {
      text
         .encode_utf16()
         .chain([0])
         .flat_map(u16::to_le_bytes)
         .collect()
   }

   fn pad(bytes: &mut Vec<u8>) {
      bytes.resize(align(bytes.len()), 0);
   }

   fn node(key: &str, value_len: u16, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
      let mut out = [0, value_len, u16::from(text)]
         .iter()
         .flat_map(|word| word.to_le_bytes())
         .collect::<Vec<u8>>();
      out.extend(utf16(key));
      pad(&mut out);
      out.extend_from_slice(value);
      for child in children {
         pad(&mut out);
         out.extend_from_slice(child);
      }
      let len = u16::try_from(out.len()).unwrap();
      out[..2].copy_from_slice(&len.to_le_bytes());
      out
   }

   fn string(key: &str, value: &str) -> Vec<u8> {
      let value = utf16(value);
      node(
         key,
         u16::try_from(value.len() / 2).unwrap(),
         true,
         &value,
         &[],
      )
   }

   /// A block with `strings` in one table and a fixed version of `fixed`.
   fn block(fixed: [u16; 4], strings: &[Vec<u8>]) -> Vec<u8> {
      let [a, b, c, d] = fixed.map(u32::from);
      let value = [FIXED_SIGNATURE, 0x0001_0000, a << 16 | b, c << 16 | d]
         .iter()
         .chain(&[0; 9])
         .flat_map(|word| word.to_le_bytes())
         .collect::<Vec<u8>>();
      let table = node("040904b0", 0, true, &[], strings);
      node("VS_VERSION_INFO", 52, false, &value, &[node(
         "StringFileInfo",
         0,
         true,
         &[],
         &[table],
      )])
   }

   #[test]
   fn reads_the_version_string_over_the_wrapped_fixed_version() {
      assert_eq!(parse(DEV_100825), Some(vec![2, 0, 100_825]));
      assert_eq!(fixed(&DEV_100825[40..92]), Some(vec![2, 0, 35_289, 0]));
      assert_eq!(parse(BUILD_2498), Some(vec![0, 1, 0, 2498]));
      assert_eq!(fixed(&BUILD_2498[40..92]), Some(vec![0, 1, 0, 2498]));
      assert_eq!(display(&parse(DEV_100825).unwrap()), "2.0.100825");
   }

   #[test]
   fn falls_back_in_order() {
      let product = block([2, 0, 3, 0], &[
         string("FileVersion", "dev build"),
         string("ProductVersion", "2.0.131072"),
      ]);
      assert_eq!(parse(&product), Some(vec![2, 0, 131_072]));
      let none = block([2, 0, 3, 0], &[string("CompanyName", "Discord Inc.")]);
      assert_eq!(parse(&none), Some(vec![2, 0, 3, 0]));
      let kernel = block([10, 0, 22621, 1], &[string(
         "FileVersion",
         "10.0.22621.1 (WinBuild.160101.0800)",
      )]);
      assert_eq!(parse(&kernel), Some(vec![10, 0, 22621, 1]));
   }

   #[test]
   fn survives_malformed_blocks() {
      assert_eq!(parse(&[]), None);
      for cut in 0..DEV_100825.len() {
         let _ = parse(&DEV_100825[..cut]);
         let mut bad = DEV_100825.to_vec();
         bad[cut] ^= 0xFF;
         let _ = parse(&bad);
      }
      // A zero-length child ends the walk instead of looping on it.
      let mut stuck = block([1, 0, 0, 0], &[]);
      stuck.extend([0; 8]);
      let len = u16::try_from(stuck.len()).unwrap();
      stuck[..2].copy_from_slice(&len.to_le_bytes());
      assert_eq!(parse(&stuck), Some(vec![1, 0, 0, 0]));
      assert_eq!(dotted("2.0."), None);
      assert_eq!(dotted("2.0.+1"), None);
      assert_eq!(dotted("2.0.4294967296"), None);
   }
}
