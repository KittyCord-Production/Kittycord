use std::fs::{File, Permissions};
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::Path;

use super::Patched;
use crate::api::local_net::base64_encode;

const NEEDED: &[u8] = b"$ORIGIN/libkittycord.so\0";
const PT_LOAD: u64 = 1;
const PT_DYNAMIC: u64 = 2;
const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_STRTAB: u64 = 5;
const DT_DEBUG: u64 = 21;

struct Segment {
    kind: u64,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

// The same edits and record as the installer's installPhoenixLib, so it can uninstall them.
pub fn patch(lib: &Path, exe: &Path) -> Result<Patched, String> {
    let dir = exe.parent().ok_or_else(|| format!("{} has no folder", exe.display()))?;
    let file = File::open(exe).map_err(|err| format!("could not open {}: {err}", exe.display()))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("could not read {}: {err}", exe.display()))?;
    let size = meta.len();
    let read = |offset: u64, len: u64| -> Result<Vec<u8>, String> {
        if offset.checked_add(len).is_none_or(|end| end > size) {
            return Err(format!("{} ends before {len} bytes at {offset:#x}", exe.display()));
        }
        let mut buf = vec![0; len as usize];
        file.read_exact_at(&mut buf, offset)
            .map_err(|err| format!("could not read {}: {err}", exe.display()))?;
        Ok(buf)
    };
    let le = |bytes: &[u8]| bytes.iter().rev().fold(0u64, |n, &b| n << 8 | u64::from(b));

    let header = read(0, 64)
        .ok()
        .filter(|header| header.starts_with(b"\x7fELF\x02\x01"))
        .ok_or_else(|| format!("{} is not a little-endian ELF64 file", exe.display()))?;
    let (phoff, phentsize, phnum) = (
        le(&header[0x20..0x28]),
        le(&header[0x36..0x38]),
        le(&header[0x38..0x3A]),
    );
    if phentsize < 56 {
        return Err(format!(
            "{} has {phentsize} byte program headers, expected 56",
            exe.display()
        ));
    }
    let mut segments = Vec::new();
    for entry in read(phoff, phnum * phentsize)?.chunks_exact(phentsize as usize) {
        let segment = Segment {
            kind: le(&entry[0..4]),
            offset: le(&entry[8..16]),
            vaddr: le(&entry[16..24]),
            filesz: le(&entry[32..40]),
            memsz: le(&entry[40..48]),
        };
        if segment.offset.checked_add(segment.filesz).is_none_or(|end| end > size)
            || segment.vaddr.checked_add(segment.filesz.max(segment.memsz)).is_none()
        {
            return Err(format!(
                "{} has a segment outside the file or address space",
                exe.display()
            ));
        }
        segments.push(segment);
    }

    let dynamic = segments
        .iter()
        .find(|segment| segment.kind == PT_DYNAMIC)
        .ok_or_else(|| format!("{} has no PT_DYNAMIC segment", exe.display()))?;
    let (mut strtab, mut debug, mut needed) = (0, None, Vec::new());
    for (i, entry) in read(dynamic.offset, dynamic.filesz)?
        .as_chunks::<16>()
        .0
        .iter()
        .enumerate()
    {
        match le(&entry[..8]) {
            DT_NULL => break,
            DT_NEEDED => needed.push(le(&entry[8..])),
            DT_STRTAB => strtab = le(&entry[8..]),
            DT_DEBUG if debug.is_none() => debug = Some(dynamic.offset + i as u64 * 16),
            _ => {}
        }
    }
    if strtab == 0 {
        return Err(format!("{} has no DT_STRTAB", exe.display()));
    }
    let (ro_index, ro) = segments
        .iter()
        .enumerate()
        .find(|(_, segment)| {
            segment.kind == PT_LOAD && strtab >= segment.vaddr && strtab < segment.vaddr + segment.filesz
        })
        .ok_or_else(|| format!("{} has no PT_LOAD segment that maps DT_STRTAB", exe.display()))?;
    let strtab_offset = strtab - ro.vaddr + ro.offset;
    if needed.iter().any(|&name| {
        strtab_offset
            .checked_add(name)
            .and_then(|offset| read(offset, NEEDED.len() as u64).ok())
            .is_some_and(|bytes| bytes == NEEDED)
    }) {
        return Ok(Patched::Already);
    }

    let debug = debug.ok_or_else(|| format!("{} has no DT_DEBUG entry to reuse", exe.display()))?;
    // glibc reads DT_NEEDED as strtab + offset without checking DT_STRSZ, so the name can sit in the padding.
    let (string_offset, string_vaddr) = (ro.offset + ro.filesz, ro.vaddr + ro.filesz);
    let extra = NEEDED.len() as u64;
    let gap = segments
        .iter()
        .flat_map(|segment| {
            [
                (segment.filesz > 0 && segment.offset >= string_offset).then(|| segment.offset - string_offset),
                (segment.memsz > 0 && segment.vaddr > string_vaddr).then(|| segment.vaddr - string_vaddr),
            ]
        })
        .flatten()
        .min()
        .unwrap_or(u64::MAX);
    if gap < extra {
        return Err(format!(
            "{} has {gap} bytes of padding after its read-only segment, {extra} are needed",
            exe.display()
        ));
    }
    let grown = ro
        .memsz
        .checked_add(extra)
        .ok_or_else(|| format!("{} has a read-only segment too large to grow", exe.display()))?;
    let edits = [
        (
            phoff + ro_index as u64 * phentsize + 32,
            [(ro.filesz + extra).to_le_bytes(), grown.to_le_bytes()].concat(),
        ),
        (string_offset, NEEDED.to_vec()),
        (
            debug,
            [DT_NEEDED.to_le_bytes(), (string_vaddr - strtab).to_le_bytes()].concat(),
        ),
    ]
    .into_iter()
    .map(|(offset, patched)| Ok((offset, read(offset, patched.len() as u64)?, patched)))
    .collect::<Result<Vec<_>, String>>()?;
    let regions = edits
        .iter()
        .map(|(offset, orig, patched)| {
            serde_json::json!({"off": offset, "orig": base64_encode(orig), "patched": base64_encode(patched)})
        })
        .collect::<Vec<_>>();
    let record = serde_json::json!({ "regions": regions }).to_string();

    let publish = |path: &Path, mode: u32, fill: &dyn Fn(&Path) -> std::io::Result<()>| -> Result<(), String> {
        let mut staged = path.as_os_str().to_owned();
        staged.push(".new");
        let staged = Path::new(&staged);
        fill(staged)
            .and_then(|()| File::open(staged))
            .and_then(|file| {
                file.set_permissions(Permissions::from_mode(mode))
                    .and_then(|()| file.sync_all())
            })
            .and_then(|()| std::fs::rename(staged, path))
            .map_err(|err| {
                let _ = std::fs::remove_file(staged);
                format!("could not write {}: {err}", path.display())
            })
    };
    publish(&dir.join("libkittycord.so"), 0o644, &|staged| {
        std::fs::copy(lib, staged).map(drop)
    })?;
    publish(exe, meta.permissions().mode() & 0o777, &|staged| {
        let out = File::create(staged)?;
        std::io::copy(&mut File::open(exe)?, &mut &out)?;
        edits
            .iter()
            .try_for_each(|(offset, _, patched)| out.write_all_at(patched, *offset))
    })?;
    publish(&dir.join("kittycord-patch.bak"), 0o644, &|staged| {
        std::fs::write(staged, &record)
    })?;
    Ok(Patched::Now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("eq-repatch-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_real_executable_is_patched_once_and_its_record_matches_the_file() {
        let dir = scratch("real");
        let (exe, lib) = (dir.join("ls"), dir.join("built.so"));
        std::fs::copy("/bin/ls", &exe).unwrap();
        std::fs::set_permissions(&exe, Permissions::from_mode(0o750)).unwrap();
        std::fs::write(&lib, b"not really a library").unwrap();
        let original = std::fs::read(&exe).unwrap();

        assert!(matches!(patch(&lib, &exe), Ok(Patched::Now)));
        assert!(matches!(patch(&lib, &exe), Ok(Patched::Already)));

        let patched = std::fs::read(&exe).unwrap();
        assert_eq!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(
            std::fs::read(dir.join("libkittycord.so")).unwrap(),
            b"not really a library"
        );
        assert_eq!(
            std::fs::metadata(dir.join("libkittycord.so"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("kittycord-patch.bak")).unwrap()).unwrap();
        let regions = record["regions"].as_array().unwrap();
        assert_eq!(regions.len(), 3);
        for region in regions {
            assert_eq!(region.as_object().unwrap().len(), 3);
            let offset = region["off"].as_u64().unwrap() as usize;
            let len = if region["patched"] == "JE9SSUdJTi9saWJlcXVpY29yZC5zbwA=" {
                23
            } else {
                16
            };
            assert_eq!(region["orig"], base64_encode(&original[offset..offset + len]));
            assert_eq!(region["patched"], base64_encode(&patched[offset..offset + len]));
            assert_ne!(region["orig"], region["patched"]);
        }
        assert!(
            regions
                .iter()
                .any(|region| region["patched"] == "JE9SSUdJTi9saWJlcXVpY29yZC5zbwA=")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_elf_is_refused_and_left_unchanged() {
        let dir = scratch("text");
        let (exe, lib) = (dir.join("discord-phoenix"), dir.join("built.so"));
        let text = b"#!/bin/sh\necho this is not an ELF file, but it is longer than a header\n".repeat(2);
        std::fs::write(&exe, &text).unwrap();
        std::fs::write(&lib, b"lib").unwrap();

        assert!(patch(&lib, &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), text);
        assert!(!dir.join("libkittycord.so").exists());
        assert!(!dir.join("kittycord-patch.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
