use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::Patched;

const INSTALL_NAME: &str = "@executable_path/../Frameworks/libkittycord.dylib";
const EXE_MAX: u64 = 1 << 30;
const CODESIGN: &str = "/usr/bin/codesign";
const LC_SEGMENT: u32 = 0x1;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_SEGMENT_64: u32 = 0x19;
const DYLIB_NAME_OFFSET: u32 = 24;

struct Spot {
    header: usize,
    at: usize,
    big: bool,
    ncmds: u32,
    sizeofcmds: u32,
    size: u32,
}

fn u32_at(data: &[u8], at: usize, big: bool) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

fn missing(data: &[u8]) -> Result<Vec<Spot>, String> {
    let wide = match u32_at(data, 0, true) {
        Some(0xcafebabe) => Some(false),
        Some(0xcafebabf) => Some(true),
        _ => None,
    };
    let slices = match wide {
        None => vec![(0, data.len())],
        Some(wide) => {
            let count = u32_at(data, 4, true).ok_or("the fat header is cut short")?;
            let entry = if wide { 32 } else { 20 };
            (0..count as usize)
                .map(|i| {
                    let at = 8 + i * entry;
                    let field = |at: usize| {
                        let low = |at: usize| u32_at(data, at, true).map(u64::from);
                        if wide {
                            Some(low(at)? << 32 | low(at + 4)?)
                        } else {
                            low(at)
                        }
                    };
                    let size_at = if wide { at + 16 } else { at + 12 };
                    field(at + 8)
                        .zip(field(size_at))
                        .and_then(|(offset, size)| {
                            let offset = usize::try_from(offset).ok()?;
                            let size = usize::try_from(size).ok()?;
                            (offset.checked_add(size)? <= data.len()).then_some((offset, size))
                        })
                        .ok_or_else(|| format!("fat entry {i} is cut short or out of range"))
                })
                .collect::<Result<Vec<_>, String>>()?
        }
    };
    let mut spots = Vec::new();
    for (start, len) in slices {
        let slice = &data[start..start + len];
        let (big, is64) = match u32_at(slice, 0, false) {
            Some(0xfeedfacf) => (false, true),
            Some(0xfeedface) => (false, false),
            Some(0xcffaedfe) => (true, true),
            Some(0xcefaedfe) => (true, false),
            _ => return Err(format!("the slice at {start:#x} is not Mach-O")),
        };
        let get = |at: usize| {
            u32_at(slice, at, big).ok_or_else(|| format!("the slice at {start:#x} is cut short at {at:#x}"))
        };
        let (ncmds, sizeofcmds) = (get(16)?, get(20)?);
        let header = if is64 { 32 } else { 28 };
        let end = header + sizeofcmds as usize;
        if end > len {
            return Err(format!("the load commands of the slice at {start:#x} run past its end"));
        }
        let mut at = header;
        let mut first = None;
        let mut found = false;
        for _ in 0..ncmds {
            let (cmd, size) = (get(at)?, get(at + 4)? as usize);
            let next = at
                .checked_add(size)
                .filter(|&next| size >= 8 && next <= end)
                .ok_or_else(|| format!("the load command at {:#x} has a bad size {size:#x}", start + at))?;
            match cmd {
                LC_LOAD_DYLIB => {
                    let name = slice.get(at + get(at + 8)? as usize..next).unwrap_or_default();
                    found |= name.split(|&b| b == 0).next() == Some(INSTALL_NAME.as_bytes());
                }
                LC_SEGMENT | LC_SEGMENT_64 => {
                    let (count_at, base, stride, field) = if cmd == LC_SEGMENT_64 {
                        (64, 72, 80, 48)
                    } else {
                        (48, 56, 68, 40)
                    };
                    for j in 0..get(at + count_at)? as usize {
                        let section = at + base + j * stride;
                        if section + stride > next {
                            return Err(format!("the segment at {:#x} runs past its command", start + at));
                        }
                        let offset = get(section + field)? as usize;
                        if offset > 0 {
                            first = Some(first.map_or(offset, |first: usize| first.min(offset)));
                        }
                    }
                }
                _ => {}
            }
            at = next;
        }
        if found {
            continue;
        }
        let first = first.ok_or_else(|| format!("the slice at {start:#x} has no section with file content"))?;
        let size = (DYLIB_NAME_OFFSET as usize + INSTALL_NAME.len() + 1).next_multiple_of(if is64 { 8 } else { 4 });
        if end + size > first.min(len) {
            return Err(format!("the slice at {start:#x} has no room after its load commands"));
        }
        if slice[end..end + size].iter().any(|&b| b != 0) {
            return Err(format!(
                "the space after the load commands of the slice at {start:#x} is not empty"
            ));
        }
        let size = size as u32;
        spots.push(Spot {
            header: start,
            at: start + end,
            big,
            ncmds: ncmds.checked_add(1).ok_or("the slice has too many load commands")?,
            sizeofcmds: sizeofcmds + size,
            size,
        });
    }
    Ok(spots)
}

fn insert(data: &mut [u8], spots: &[Spot]) {
    for spot in spots {
        for (at, value) in [
            (spot.header + 16, spot.ncmds),
            (spot.header + 20, spot.sizeofcmds),
            (spot.at, LC_LOAD_DYLIB),
            (spot.at + 4, spot.size),
            (spot.at + 8, DYLIB_NAME_OFFSET),
            (spot.at + 12, 2),
        ] {
            let bytes = if spot.big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            };
            data[at..at + 4].copy_from_slice(&bytes);
        }
        let name = spot.at + DYLIB_NAME_OFFSET as usize;
        data[name..name + INSTALL_NAME.len()].copy_from_slice(INSTALL_NAME.as_bytes());
    }
}

fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let out = command
        .output()
        .map_err(|err| format!("could not run {command:?}: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

// The same files as the installer's Phoenix patch, so the installer can uninstall it.
pub fn patch(lib: &Path, exe: &Path) -> Result<Patched, String> {
    let (contents, app) = exe
        .parent()
        .and_then(Path::parent)
        .and_then(|contents| Some((contents, contents.parent()?)))
        .ok_or_else(|| format!("{} is not inside an app bundle", exe.display()))?;
    let mut data = Vec::new();
    std::fs::File::open(exe)
        .and_then(|file| file.take(EXE_MAX + 1).read_to_end(&mut data))
        .map_err(|err| format!("could not read {}: {err}", exe.display()))?;
    if data.len() as u64 > EXE_MAX {
        return Err(format!("{} is larger than {EXE_MAX} bytes", exe.display()));
    }
    let spots = missing(&data).map_err(|err| format!("{}: {err}", exe.display()))?;
    let backup = app.with_extension("app.kittycord-backup");
    let orig = backup.join("Discord.orig");
    let record = backup.join("installed.sha256");
    // The record is written last, so an exe that has the load command but no record was never signed.
    if spots.is_empty() && record.is_file() {
        return Ok(Patched::Already);
    }

    if !spots.is_empty() {
        std::fs::create_dir_all(&backup)
            .and_then(|()| std::fs::write(&orig, &data))
            .map_err(|err| format!("could not write {}: {err}", orig.display()))?;
        let resources = contents.join("_CodeSignature/CodeResources");
        let resources_orig = backup.join("CodeResources.orig");
        if resources.is_file() {
            std::fs::copy(&resources, &resources_orig).map(drop)
        } else {
            std::fs::remove_file(&resources_orig).or_else(|err| match err.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(err),
            })
        }
        .map_err(|err| {
            format!(
                "could not back up {} to {}: {err}",
                resources.display(),
                resources_orig.display()
            )
        })?;
    }
    let entitlements = run(Command::new(CODESIGN)
        .args(["-d", "--entitlements", "-", "--xml"])
        .arg(if orig.is_file() { orig.as_path() } else { exe }))?;

    let dylib = contents.join("Frameworks/libkittycord.dylib");
    std::fs::create_dir_all(contents.join("Frameworks"))
        .and_then(|()| std::fs::copy(lib, &dylib))
        .map_err(|err| format!("could not copy {} to {}: {err}", lib.display(), dylib.display()))?;
    if !spots.is_empty() {
        insert(&mut data, &spots);
        let mut staged = exe.as_os_str().to_owned();
        staged.push(".new");
        let staged = PathBuf::from(staged);
        std::fs::write(&staged, &data)
            .and_then(|()| std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)))
            .and_then(|()| std::fs::rename(&staged, exe))
            .map_err(|err| {
                let _ = std::fs::remove_file(&staged);
                format!("could not write {}: {err}", exe.display())
            })?;
    }

    run(Command::new(CODESIGN).args(["-f", "-s", "-"]).arg(&dylib))?;
    let mut sign = Command::new(CODESIGN);
    sign.args(["-f", "-s", "-"]);
    let plist = std::env::temp_dir().join(format!("kittycord-entitlements-{}.plist", std::process::id()));
    if !entitlements.is_empty() {
        std::fs::write(&plist, &entitlements).map_err(|err| format!("could not write {}: {err}", plist.display()))?;
        sign.arg("--entitlements").arg(&plist);
    }
    let signed = run(sign.arg(app));
    let _ = std::fs::remove_file(&plist);
    signed?;

    let sum = run(Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(exe))?;
    let sum = String::from_utf8_lossy(&sum);
    let hex = sum
        .split_whitespace()
        .next()
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| format!("shasum printed {sum:?} for {}", exe.display()))?;
    std::fs::create_dir_all(&backup)
        .and_then(|()| std::fs::write(&record, hex.to_ascii_lowercase()))
        .map_err(|err| format!("could not write {}: {err}", record.display()))?;
    Ok(Patched::Now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn thin(free: usize) -> Vec<u8> {
        let content = 32 + 152 + free;
        let mut data = vec![0; content + 16];
        for (at, value) in [
            (0, 0xfeedfacf),
            (16, 1),
            (20, 152),
            (32, LC_SEGMENT_64),
            (36, 152),
            (32 + 64, 1),
            (32 + 72 + 48, content as u32),
        ] {
            put(&mut data, at, value);
        }
        data
    }

    fn fat(slices: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0; 8 + 20 * slices.len()];
        data[..4].copy_from_slice(&0xcafebabeu32.to_be_bytes());
        data[4..8].copy_from_slice(&(slices.len() as u32).to_be_bytes());
        for (i, slice) in slices.iter().enumerate() {
            let entry = 8 + 20 * i;
            let offset = data.len() as u32;
            data[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
            data[entry + 12..entry + 16].copy_from_slice(&(slice.len() as u32).to_be_bytes());
            data.extend_from_slice(slice);
        }
        data
    }

    fn read(data: &[u8], at: usize) -> u32 {
        u32_at(data, at, false).unwrap()
    }

    #[test]
    fn a_thin_binary_gets_the_load_command_right_after_its_others() {
        let mut data = thin(80);
        let spots = missing(&data).unwrap();
        insert(&mut data, &spots);
        assert_eq!((read(&data, 16), read(&data, 20)), (2, 232));
        assert_eq!(
            [read(&data, 184), read(&data, 188), read(&data, 192), read(&data, 196)],
            [0xc, 80, 24, 2]
        );
        assert_eq!(&data[208..256], b"@executable_path/../Frameworks/libkittycord.dylib");
        assert!(data[256..264].iter().all(|&b| b == 0));
    }

    #[test]
    fn an_inserted_library_is_found_and_not_added_again() {
        let mut data = thin(160);
        let spots = missing(&data).unwrap();
        insert(&mut data, &spots);
        let once = data.clone();
        let spots = missing(&data).unwrap();
        assert!(spots.is_empty());
        insert(&mut data, &spots);
        assert_eq!(data, once);
    }

    #[test]
    fn too_little_free_space_is_refused() {
        let data = thin(72);
        let err = missing(&data).err().unwrap();
        assert_eq!(err, "the slice at 0x0 has no room after its load commands");
    }

    #[test]
    fn bytes_after_the_load_commands_are_not_overwritten() {
        let mut data = thin(80);
        data[200] = 1;
        let err = missing(&data).err().unwrap();
        assert_eq!(
            err,
            "the space after the load commands of the slice at 0x0 is not empty"
        );
    }

    #[test]
    fn a_load_command_past_the_table_is_refused() {
        let mut data = thin(80);
        put(&mut data, 36, 160);
        let err = missing(&data).err().unwrap();
        assert_eq!(err, "the load command at 0x20 has a bad size 0xa0");
    }

    #[test]
    fn every_slice_of_a_fat_binary_gets_the_load_command() {
        let mut data = fat(&[thin(80), thin(96)]);
        let spots = missing(&data).unwrap();
        assert_eq!(spots.len(), 2);
        insert(&mut data, &spots);
        assert!(missing(&data).unwrap().is_empty());
        let second = 48 + thin(80).len();
        assert_eq!((read(&data, 48 + 16), read(&data, second + 16)), (2, 2));
    }

    #[test]
    fn a_fat_binary_with_one_full_slice_is_refused_whole() {
        let data = fat(&[thin(80), thin(72)]);
        let before = data.clone();
        let err = missing(&data).err().unwrap();
        assert_eq!(err, "the slice at 0x148 has no room after its load commands");
        assert_eq!(data, before);
    }

    #[test]
    fn the_phoenix_binary_takes_the_load_command_once() {
        let Ok(path) = std::env::var("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let mut data = std::fs::read(path).unwrap();
        let spots = missing(&data).unwrap();
        assert_eq!(spots.len(), 1);
        insert(&mut data, &spots);
        assert!(missing(&data).unwrap().is_empty());
    }
}
