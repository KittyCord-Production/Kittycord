// DependentLoadFlags in the load config of a PE32+ exe, which Windows reads to decide where the
// exe's DLL imports may load from, and the record kept to put it back. Shared with
// equicord-inject by #[path].

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const APP_DIR: u16 = 0x0200;
pub const RECORD: &str = "kittycord-loadcfg.bak";
pub const BRANDING_RECORD: &str = "kittycord-branding.bak";
pub const BRANDING_NAME: &str = "kittycord-branding.txt";
pub const BRANDING_ICON: &str = "kittycord-branding.ico";
const HEADERS_BYTES: usize = 0x2000;
const PE32_PLUS: u16 = 0x20B;
const LOAD_CONFIG_ENTRY: usize = 112 + 10 * 8;
const SECTION_HEADER_BYTES: usize = 40;
const DEPENDENT_LOAD_FLAGS: u64 = 0x4E;
const LOAD_CONFIG_MIN_BYTES: u64 = 0x50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileOffset(pub u64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildStamp(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DependentFlags(pub u16);

impl DependentFlags {
    pub fn allows_app_dir(self) -> bool {
        self.0 & APP_DIR != 0
    }

    pub fn with_app_dir(self) -> DependentFlags {
        DependentFlags(self.0 | APP_DIR)
    }

    #[allow(dead_code, reason = "only the loader's krisp patch clears the bit")]
    pub fn without_app_dir(self) -> DependentFlags {
        DependentFlags(self.0 & !APP_DIR)
    }
}

pub struct LoadFlags {
    pub offset: FileOffset,
    pub value: DependentFlags,
    pub build: BuildStamp,
}

impl LoadFlags {
    pub fn record(&self) -> String {
        format!("{} {} {}", self.offset.0, self.value.0, self.build.0)
    }
}

#[derive(Debug, PartialEq)]
pub struct SavedFlags {
    pub offset: FileOffset,
    pub value: DependentFlags,
    pub build: Option<BuildStamp>,
}

impl SavedFlags {
    #[allow(dead_code, reason = "only equicord-inject reads the record back")]
    pub fn parse(text: &str) -> Option<SavedFlags> {
        let mut fields = text.split_whitespace();
        let (offset, value) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
        Some(SavedFlags {
            offset: FileOffset(offset),
            value: DependentFlags(value),
            build: fields.next().and_then(|build| build.parse().ok()).map(BuildStamp),
        })
    }
}

pub fn load_flags(exe: &Path) -> Option<LoadFlags> {
    let mut file = std::fs::File::open(exe).ok()?;
    let mut headers = vec![0u8; HEADERS_BYTES];
    file.read_exact(&mut headers).ok()?;
    let (offset, build) = locate(&headers)?;
    file.seek(SeekFrom::Start(offset.0)).ok()?;
    let mut value = [0u8; 2];
    file.read_exact(&mut value).ok()?;
    Some(LoadFlags {
        offset,
        value: DependentFlags(u16::from_le_bytes(value)),
        build,
    })
}

fn locate(headers: &[u8]) -> Option<(FileOffset, BuildStamp)> {
    let u16_at = |at: usize| {
        Some(u16::from_le_bytes(
            headers.get(at..at.checked_add(2)?)?.try_into().ok()?,
        ))
    };
    let u32_at = |at: usize| {
        Some(u32::from_le_bytes(
            headers.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    if !headers.starts_with(b"MZ") {
        return None;
    }
    let pe = usize::try_from(u32_at(0x3C)?).ok()?;
    let optional = pe.checked_add(24)?;
    if headers.get(pe..pe.checked_add(4)?)? != b"PE\0\0" || u16_at(optional)? != PE32_PLUS {
        return None;
    }
    let sections = usize::from(u16_at(pe.checked_add(6)?)?);
    let build = BuildStamp(u32_at(pe.checked_add(8)?)?);
    let load_config_entry = optional.checked_add(LOAD_CONFIG_ENTRY)?;
    let load_config = u64::from(u32_at(load_config_entry)?);
    let load_config_bytes = u64::from(u32_at(load_config_entry.checked_add(4)?)?);
    if load_config == 0 || load_config_bytes < LOAD_CONFIG_MIN_BYTES {
        return None;
    }
    let first_section = optional.checked_add(usize::from(u16_at(pe.checked_add(20)?)?))?;
    for index in 0..sections {
        let at = first_section.checked_add(index.checked_mul(SECTION_HEADER_BYTES)?)?;
        let size = u64::from(u32_at(at.checked_add(8)?)?);
        let start = u64::from(u32_at(at.checked_add(12)?)?);
        let raw_size = u64::from(u32_at(at.checked_add(16)?)?);
        let raw = u64::from(u32_at(at.checked_add(20)?)?);
        if start <= load_config && load_config < start.checked_add(size)? {
            let into_section = load_config - start;
            if into_section.checked_add(LOAD_CONFIG_MIN_BYTES)? > raw_size {
                return None;
            }
            let offset = raw.checked_add(into_section)?.checked_add(DEPENDENT_LOAD_FLAGS)?;
            return Some((FileOffset(offset), build));
        }
    }
    None
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const SHIPPED_FLAGS: u16 = 0x0800;
    pub const BUILD: u32 = 0x6000_0001;

    pub fn discord_exe(build: u32, load_config_rva: u32, flags: u16) -> Vec<u8> {
        let mut exe = vec![0u8; 0x3000];
        let put16 = |exe: &mut [u8], at: usize, value: u16| exe[at..at + 2].copy_from_slice(&value.to_le_bytes());
        let put32 = |exe: &mut [u8], at: usize, value: u32| exe[at..at + 4].copy_from_slice(&value.to_le_bytes());
        exe[..2].copy_from_slice(b"MZ");
        put32(&mut exe, 0x3C, 0x80);
        exe[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut exe, 0x86, 1);
        put32(&mut exe, 0x88, build);
        put16(&mut exe, 0x98, PE32_PLUS);
        put16(&mut exe, 0x94, 240);
        put32(&mut exe, 0x98 + 192, load_config_rva);
        put32(&mut exe, 0x98 + 196, 0x140);
        put32(&mut exe, 0x188 + 8, 0x1000);
        put32(&mut exe, 0x188 + 12, 0x3000);
        put32(&mut exe, 0x188 + 16, 0x1000);
        put32(&mut exe, 0x188 + 20, 0x2000);
        put16(&mut exe, 0x2000 + (load_config_rva as usize - 0x3000) + 0x4E, flags);
        exe
    }

    #[test]
    fn the_flags_of_a_pe32_plus_exe_are_found() {
        let exe = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        assert_eq!(locate(&exe), Some((FileOffset(0x205E), BuildStamp(BUILD))));
    }

    #[test]
    fn a_pe32_exe_is_refused() {
        let mut exe = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        exe[0x98..0x9A].copy_from_slice(&0x10Bu16.to_le_bytes());
        assert_eq!(locate(&exe), None);
    }

    #[test]
    fn a_load_config_past_the_section_data_is_refused() {
        let mut exe = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        exe[0x188 + 16..0x188 + 20].copy_from_slice(&0x10u32.to_le_bytes());
        assert_eq!(locate(&exe), None);
    }

    #[test]
    fn a_load_config_too_small_for_the_flags_is_refused() {
        let mut exe = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        exe[0x98 + 196..0x98 + 200].copy_from_slice(&0x4Eu32.to_le_bytes());
        assert_eq!(locate(&exe), None);
    }

    #[test]
    fn a_file_without_the_dos_magic_is_refused() {
        let mut exe = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        exe[..2].copy_from_slice(b"ZM");
        assert_eq!(locate(&exe), None);
    }

    #[test]
    fn offsets_past_the_headers_are_refused() {
        let mut pe_at_the_end = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        pe_at_the_end[0x3C..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(locate(&pe_at_the_end), None);

        let mut section_past_the_headers = discord_exe(BUILD, 0x3010, SHIPPED_FLAGS);
        section_past_the_headers[0x94..0x96].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(locate(&section_past_the_headers), None);
    }

    #[test]
    fn the_app_dir_bit_is_set_and_cleared_alone() {
        assert_eq!(DependentFlags(0x0800).with_app_dir(), DependentFlags(0x0A00));
        assert_eq!(DependentFlags(0x0A00).without_app_dir(), DependentFlags(0x0800));
        assert_eq!(DependentFlags(0x0800).without_app_dir(), DependentFlags(0x0800));
        assert!(DependentFlags(0x0A00).allows_app_dir() && !DependentFlags(0x0800).allows_app_dir());
    }

    #[test]
    fn a_record_reads_back_what_was_written() {
        let flags = LoadFlags {
            offset: FileOffset(0x205E),
            value: DependentFlags(SHIPPED_FLAGS),
            build: BuildStamp(BUILD),
        };
        assert_eq!(
            SavedFlags::parse(&flags.record()),
            Some(SavedFlags {
                offset: FileOffset(0x205E),
                value: DependentFlags(SHIPPED_FLAGS),
                build: Some(BuildStamp(BUILD)),
            })
        );
    }

    #[test]
    fn a_record_without_a_build_still_reads() {
        assert_eq!(
            SavedFlags::parse("8286 2048"),
            Some(SavedFlags {
                offset: FileOffset(8286),
                value: DependentFlags(2048),
                build: None,
            })
        );
        assert_eq!(SavedFlags::parse("8286"), None);
    }

    #[test]
    fn the_record_is_offset_value_and_build() {
        let flags = LoadFlags {
            offset: FileOffset(0x205E),
            value: DependentFlags(SHIPPED_FLAGS),
            build: BuildStamp(BUILD),
        };
        assert_eq!(flags.record(), "8286 2048 1610612737");
    }
}
