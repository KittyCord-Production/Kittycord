//! Patches a decrypted iOS IPA so Phoenix opens without the client-access
//! gate or a build expiry and loads the plugin runtime, the build the site
//! hands the user to sideload.

use std::{
   borrow::Cow,
   collections::BTreeMap,
   ops::Range,
};

use phoenix_sigs::{
   PLUGIN_BUNDLE,
   file::MachOFile,
   index::{
      Index,
      Isa,
   },
   ios,
   locate,
};

use crate::{
   Bundled,
   Error,
   icon_aliases,
   zip::{
      self,
      Attributes,
      Entry,
      Source,
      Writer,
   },
};

/// `mov w0, #1; ret`, which makes an evaluator report access.
const RETURN_TRUE: [u8; 8] = [0x20, 0x00, 0x80, 0x52, 0xC0, 0x03, 0x5F, 0xD6];
/// `str wzr, [x8]; ret`, which makes the expiry check report a valid build.
const RETURN_VALID: [u8; 8] = [0x1F, 0x01, 0x00, 0xB9, 0xC0, 0x03, 0x5F, 0xD6];

/// The Mach-O inside the framework, by the suffix of its archive path.
const FRAMEWORK: &str = "PhoenixFatClient.framework/PhoenixFatClient";
/// The Hermes bundle holding the Phoenix switch experiment.
const JS_BUNDLE: &str = "Payload/Discord.app/main.jsbundle";
/// The app's executable, which gets the load command for [`LOADER`].
const EXECUTABLE: &str = "Payload/Discord.app/Discord";
/// The app's `Info.plist`, where thinned IPAs list `UISupportedDevices`.
const INFO_PLIST: &str = "Payload/Discord.app/Info.plist";
/// Where the loader and, beside it, [`PLUGIN_BUNDLE`] go.
const FRAMEWORKS: &str = "Payload/Discord.app/Frameworks/";
const LOADER: &str = "libphoenix.dylib";
/// The path [`EXECUTABLE`] loads [`LOADER`] from.
const LOADER_PATH: &str = "@executable_path/Frameworks/libphoenix.dylib";
/// Discord 358.0 asks for iOS 18.0 in its `Info.plist`, but every Mach-O in
/// the app is built for 16.0 and weak-links the newer frameworks.
const MINIMUM_OS: &str = "16.0";

/// A piece of the patched IPA, in file order.
pub enum Part<'a> {
   /// This range of the input, unchanged.
   Copy(Range<usize>),
   Bytes(Cow<'a, [u8]>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
   Framework,
   Bundle,
   Executable,
   InfoPlist,
   /// Absent from builds that predate it, so not required.
   Aliases,
}

impl Target {
   const REQUIRED: [Self; 3] = [Self::Framework, Self::Bundle, Self::Executable];

   fn of(name: &str) -> Option<Self> {
      match name {
         JS_BUNDLE => Some(Self::Bundle),
         EXECUTABLE => Some(Self::Executable),
         INFO_PLIST => Some(Self::InfoPlist),
         _ if name.contains("/Frameworks/") && name.ends_with(FRAMEWORK) => Some(Self::Framework),
         _ if name.contains("/Frameworks/") && name.ends_with(icon_aliases::IOS_PATH) => {
            Some(Self::Aliases)
         },
         _ => None,
      }
   }

   const fn path(self) -> &'static str {
      match self {
         Self::Framework => FRAMEWORK,
         Self::Bundle => JS_BUNDLE,
         Self::Executable => EXECUTABLE,
         Self::InfoPlist => INFO_PLIST,
         Self::Aliases => icon_aliases::IOS_PATH,
      }
   }
}

/// Opens the access gate, offers the Phoenix switch and adds `loader` with
/// `plugins` to a decrypted IPA, handing the result to `emit` in order.
///
/// The patched and added files are stored uncompressed, and every other entry
/// is a [`Part::Copy`] of its bytes in `ipa`. Only one patched file is in
/// memory at a time, so a phone's browser can patch a 230 MB IPA.
pub fn build_patched_ipa<'a, S: Source + ?Sized>(
   ipa: &S,
   loader: &'a [u8],
   plugins: &BTreeMap<String, Bundled>,
   mut emit: impl FnMut(Part<'a>) -> Result<(), Error>,
) -> Result<(), Error> {
   let records = zip::read_from(ipa)?;
   let added = [LOADER, PLUGIN_BUNDLE].map(|name| format!("{FRAMEWORKS}{name}"));
   for target in Target::REQUIRED {
      if !records
         .iter()
         .any(|record| Target::of(&record.name) == Some(target))
      {
         return Err(Error::Host(format!(
            "{} not found in the IPA",
            target.path()
         )));
      }
   }

   let shared = records
      .iter()
      .find(|record| {
         record.name.contains("/Frameworks/") && record.name.ends_with(icon_aliases::IOS_SHARED)
      })
      .map(|record| record.contents(ipa))
      .transpose()?
      .unwrap_or_default();
   let shared = String::from_utf8_lossy(&shared);

   let mut writer = Writer::unaligned();
   for record in records
      .iter()
      .filter(|record| !added.contains(&record.name))
   {
      let Some(target) = Target::of(&record.name) else {
         let local = writer.local_with_attrs(
            &record.name,
            record.method,
            record.crc,
            record.size,
            record.data.len(),
            record.attrs,
         )?;
         emit(Part::Bytes(Cow::Owned(local)))?;
         emit(Part::Copy(record.data.clone()))?;
         continue;
      };
      let mut data = record.contents(ipa)?;
      match target {
         Target::Framework => patch_framework(&record.name, &mut data)?,
         Target::Bundle => offer_switch(&mut data),
         Target::Executable => load_weak(&record.name, &mut data, LOADER_PATH)?,
         Target::InfoPlist => {
            strip_supported_devices(&mut data);
            lower_minimum_os(&mut data);
         },
         Target::Aliases => {
            if let Some(restored) =
               icon_aliases::restore(&data, icon_aliases::Format::Ios { shared: &shared })
            {
               data = restored;
            }
         },
      }
      stored(
         &mut writer,
         Entry::stored(record.name.clone(), data)?.with_attrs(record.attrs),
         &mut emit,
      )?;
   }

   let bundle = crate::bundle(plugins)?;
   let [loader_name, bundle_name] = added;
   stored(
      &mut writer,
      Entry::stored(loader_name, loader)?.with_attrs(Attributes::unix(0o100_755)),
      &mut emit,
   )?;
   stored(
      &mut writer,
      Entry::stored(bundle_name, bundle)?.with_attrs(Attributes::unix(0o100_644)),
      &mut emit,
   )?;

   for part in writer.finish()? {
      emit(Part::Bytes(Cow::Owned(part)))?;
   }
   Ok(())
}

fn stored<'a>(
   writer: &mut Writer,
   entry: Entry<'a>,
   emit: &mut impl FnMut(Part<'a>) -> Result<(), Error>,
) -> Result<(), Error> {
   let local = writer.local_with_attrs(
      &entry.name,
      entry.method,
      entry.crc,
      entry.size,
      entry.raw.len(),
      entry.attrs,
   )?;
   emit(Part::Bytes(Cow::Owned(local)))?;
   emit(Part::Bytes(entry.raw))
}

const MH_MAGIC_64: u32 = 0xFEED_FACF;
const LC_SEGMENT_64: u32 = 0x19;
const LC_LOAD_DYLIB: u32 = 0xC;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const HEADER: usize = 32;
/// `cmd`, `cmdsize`, the name's offset, timestamp and both versions.
const DYLIB_COMMAND: u32 = 24;

/// Adds an `LC_LOAD_WEAK_DYLIB` for `dylib` to a thin arm64 Mach-O, in the
/// padding between its load commands and its first section. Weak, so a
/// missing loader leaves Discord running without plugins. Does nothing when
/// the binary already loads `dylib`.
fn load_weak(path: &str, data: &mut [u8], dylib: &str) -> Result<(), Error> {
   let fail = |what: &str| Error::Host(format!("{path}: {what}"));
   let word = |data: &[u8], at: usize| {
      data
         .get(at..at + 4)
         .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
         .ok_or_else(|| fail("load commands run past the file"))
   };
   if word(data, 0)? != MH_MAGIC_64 {
      return Err(fail("not a thin 64-bit Mach-O"));
   }
   let count = word(data, 16)?;
   let size = word(data, 20)?;

   let mut at = HEADER;
   let mut first_section = usize::MAX;
   for _ in 0..count {
      let (cmd, cmdsize) = (word(data, at)?, word(data, at + 4)? as usize);
      match cmd {
         LC_SEGMENT_64 => {
            for section in 0..word(data, at + 64)? as usize {
               let offset = word(data, at + 72 + section * 80 + 48)? as usize;
               if offset != 0 {
                  first_section = first_section.min(offset);
               }
            }
         },
         LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB => {
            let name = data
               .get(at + word(data, at + 8)? as usize..at + cmdsize)
               .ok_or_else(|| fail("a dylib name runs past its command"))?;
            if name.split(|&byte| byte == 0).next() == Some(dylib.as_bytes()) {
               return Ok(());
            }
         },
         _ => {},
      }
      at += cmdsize;
   }

   let name = DYLIB_COMMAND as usize;
   let cmdsize = (name + dylib.len() + 1).next_multiple_of(8);
   let cmdsize_word = u32::try_from(cmdsize).map_err(|_| fail("the dylib path is too long"))?;
   let end = HEADER + size as usize;
   let free = data
      .get_mut(end..end + cmdsize)
      .filter(|_| end + cmdsize <= first_section)
      .filter(|free| free.iter().all(|&byte| byte == 0))
      .ok_or_else(|| fail("no room for another load command"))?;
   let fields = [
      LC_LOAD_WEAK_DYLIB,
      cmdsize_word,
      DYLIB_COMMAND,
      2,
      0x1_0000,
      0x1_0000,
   ];
   for (slot, field) in free.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
      *slot = field.to_le_bytes();
   }
   free[name..name + dylib.len()].copy_from_slice(dylib.as_bytes());

   data[16..20].copy_from_slice(&(count + 1).to_le_bytes());
   data[20..24].copy_from_slice(&(size + cmdsize_word).to_le_bytes());
   Ok(())
}

/// Makes the Phoenix switch experiment's default config its enabled variation,
/// so Settings offers the switch without the staff flag.
///
/// The switch is a convenience, so a bundle it does not decode in is left as
/// is rather than failing the whole patch.
fn offer_switch(data: &mut [u8]) {
   let Ok(switch) = ios::switch_entrypoint(data) else {
      return;
   };
   let enabled = switch.enabled_config;
   data.copy_within(
      enabled..enabled + ios::OBJECT_BUFFERS,
      switch.default_config,
   );
}

/// Makes both `ClientAccessGate` evaluators return true and the build expiry
/// check report a valid build in a thin arm64 `PhoenixFatClient`. Both
/// evaluators are patched because they share a lock and patching one crashes
/// the client. A canary build otherwise disconnects and shows "Build expired"
/// 14 days after it was built. The media viewer's favorite star patches go in
/// too, since signed iOS code cannot be patched at runtime, and a build they
/// miss on is left without them.
fn patch_framework(path: &str, data: &mut [u8]) -> Result<(), Error> {
   let writes = {
      let file = MachOFile::parse(path, data).map_err(Error::Elf)?;
      let ix = Index::new(&file.image, Isa::Aarch64);
      let gates = locate::mobile::access_gate(&ix).map_err(Error::Host)?;
      let expiry = locate::mobile::build_expiry(&ix).map_err(Error::Host)?;
      let star = locate::mobile::viewer_star(&ix).map_or_else(|_| Vec::new(), Vec::from);
      [
         ("access gate", gates[0], &RETURN_TRUE[..]),
         ("access gate", gates[1], &RETURN_TRUE[..]),
         ("build expiry", expiry, &RETURN_VALID[..]),
      ]
      .into_iter()
      .chain(
         star
            .iter()
            .map(|patch| ("viewer star", patch.site, &patch.patched[..patch.len])),
      )
      .map(|(what, vaddr, code)| {
         file
            .file_offset(vaddr)
            .map(|at| (what, at, code.to_vec()))
            .ok_or_else(|| Error::Host(format!("{path}: {what} {vaddr:#x} has no file backing")))
      })
      .collect::<Vec<_>>()
   };

   for write in writes {
      let (what, at, code) = write?;
      data
         .get_mut(at..at + code.len())
         .ok_or_else(|| Error::Host(format!("{path}: {what} at {at:#x} runs past the file")))?
         .copy_from_slice(&code);
   }
   Ok(())
}

/// Removes `UISupportedDevices` from an XML `Info.plist` so thinned iPad IPAs
/// can be sideloaded onto iPhones (which `UIDeviceFamily` already allows).
fn strip_supported_devices(data: &mut Vec<u8>) {
   let Ok(text) = std::str::from_utf8(data) else {
      return;
   };
   let Some(key_at) = text.find("<key>UISupportedDevices</key>") else {
      return;
   };
   let line_start = text[..key_at].rfind('\n').map_or(key_at, |pos| pos + 1);
   let rest = &text[key_at..];
   let Some(end_rel) = rest.find("</array>") else {
      return;
   };
   let mut remove_end = key_at + end_rel + "</array>".len();
   if text[remove_end..].starts_with('\r') {
      remove_end += 1;
   }
   if text[remove_end..].starts_with('\n') {
      remove_end += 1;
   }
   data.drain(line_start..remove_end);
}

/// Sets `MinimumOSVersion` in an XML `Info.plist` to [`MINIMUM_OS`] when it
/// asks for a newer iOS.
fn lower_minimum_os(data: &mut Vec<u8>) {
   let Ok(text) = std::str::from_utf8(data) else {
      return;
   };
   let Some(key_at) = text.find("<key>MinimumOSVersion</key>") else {
      return;
   };
   let Some(open) = text[key_at..].find("<string>").map(|pos| key_at + pos + "<string>".len())
   else {
      return;
   };
   let Some(close) = text[open..].find("</string>").map(|pos| open + pos) else {
      return;
   };
   let major = |version: &str| version.split('.').next()?.trim().parse::<u32>().ok();
   if major(&text[open..close]) <= major(MINIMUM_OS) {
      return;
   }
   data.splice(open..close, MINIMUM_OS.bytes());
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn strips_ui_supported_devices_from_xml_plist() {
      let mut plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<dict>
	<key>CFBundleName</key>
	<string>Discord</string>
	<key>UISupportedDevices</key>
	<array>
		<string>iPad14,1</string>
	</array>
	<key>UIDeviceFamily</key>
	<array>
		<integer>1</integer>
	</array>
</dict>
"#
      .to_vec();
      strip_supported_devices(&mut plist);
      let out = String::from_utf8(plist).unwrap();
      assert!(!out.contains("UISupportedDevices"));
      assert!(!out.contains("iPad14,1"));
      assert!(out.contains("UIDeviceFamily"));
   }
}
