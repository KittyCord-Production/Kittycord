use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use super::brand::{Brand, ICON};
use super::load_config::{BRANDING_ICON, BRANDING_NAME, BRANDING_RECORD as RECORD};

const MAX_SECTION: usize = 4 << 20;
const TAG: &[u8; 4] = b"EQB1";

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(path: *const u16, file: Handle, flags: u32) -> Handle;
    fn FindResourceW(module: Handle, name: *const c_void, kind: *const c_void) -> Handle;
    fn SizeofResource(module: Handle, resource: Handle) -> u32;
    fn LoadResource(module: Handle, resource: Handle) -> Handle;
    fn LockResource(resource: Handle) -> *const u8;
    fn FreeLibrary(module: Handle) -> i32;
}

struct Resources(Handle);

impl Resources {
    fn open(path: &Path) -> io::Result<Self> {
        let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the data/image resource flags map a PE for resource access without executing it.
        let module = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), 0x22) };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(module))
    }

    fn bytes(&self, kind: u16, name: u16) -> io::Result<&[u8]> {
        // SAFETY: these two integer IDs use the documented MAKEINTRESOURCE representation.
        let resource = unsafe { FindResourceW(self.0, name as usize as *const _, kind as usize as *const _) };
        if resource.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: resource belongs to this still-mapped module.
        let (length, data) = unsafe { (SizeofResource(self.0, resource), LoadResource(self.0, resource)) };
        if data.is_null() || !(1..=MAX_SECTION).contains(&(length as usize)) {
            return Err(invalid("invalid Phoenix resource size"));
        }
        // SAFETY: LockResource borrows the resource bytes until the owning module is released.
        let ptr = unsafe { LockResource(data) };
        if ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the mapping owns exactly this initialized range for at least the lifetime of self.
        Ok(unsafe { std::slice::from_raw_parts(ptr, length as usize) })
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        // SAFETY: this is the reference acquired by LoadLibraryExW.
        unsafe { FreeLibrary(self.0) };
    }
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn le16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn le32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

// All edits are fixed-size writes in .rsrc. The PE layout and loader flags keep their offsets.
fn resource_section(file: &mut File) -> io::Result<Option<(u32, u64, Vec<u8>)>> {
    fn location(header: &[u8]) -> Option<(u32, u64, usize)> {
        let pe = le32(header, 0x3c)? as usize;
        if !header.starts_with(b"MZ") || header.get(pe..)?.get(..4)? != b"PE\0\0" {
            return None;
        }
        let count = le16(header, pe + 6)? as usize;
        let stamp = le32(header, pe + 8)?;
        let offset = pe + 24 + le16(header, pe + 20)? as usize;
        let sections = header.get(offset..offset.checked_add(count * 40)?)?;
        let section = sections
            .as_chunks::<40>()
            .0
            .iter()
            .find(|section| section.starts_with(b".rsrc\0"))?;
        Some((stamp, le32(section, 20)?.into(), le32(section, 16)? as usize))
    }

    file.rewind()?;
    let mut header = Vec::new();
    (&mut *file).take(0x2000).read_to_end(&mut header)?;
    let Some((stamp, offset, size)) = location(&header) else {
        return Ok(None);
    };
    if !(1..=MAX_SECTION).contains(&size) || offset + size as u64 > file.metadata()?.len() {
        return Err(invalid("Phoenix resource section is outside the executable"));
    }
    let mut section = vec![0; size];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut section)?;
    Ok(Some((stamp, offset, section)))
}

fn unique_offset(haystack: &[u8], data: &[u8]) -> io::Result<usize> {
    let mut matches = haystack
        .windows(data.len())
        .enumerate()
        .filter(|(_, window)| *window == data);
    match (matches.next(), matches.next()) {
        (Some((offset, _)), None) => Ok(offset),
        _ => Err(invalid("Phoenix resource data is missing or ambiguous")),
    }
}

fn brand_version(resource: &[u8], name: &str) -> io::Result<Vec<u8>> {
    fn walk(bytes: &[u8], at: usize, depth: u8, name: &str, found: &mut u8) -> Option<(usize, Vec<u8>)> {
        let length = le16(bytes, at)? as usize;
        let count = le16(bytes, at + 2)? as usize;
        let kind = le16(bytes, at + 4)?;
        let end = at.checked_add(length)?;
        if depth > 4 || length < 8 || end > bytes.len() || kind > 1 {
            return None;
        }
        let key = bytes.get(at + 6..end)?.as_chunks::<2>().0;
        let end_key = key.iter().position(|word| *word == [0, 0])?;
        let key = String::from_utf16(
            &key[..end_key]
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
        .ok()?;
        let value = (at + 6 + 2 * (end_key + 1)).next_multiple_of(4);
        let value_end = value.checked_add(count * (usize::from(kind) + 1))?;
        if value_end > end {
            return None;
        }
        let field = match key.as_str() {
            "FileDescription" => 1,
            "ProductName" => 2,
            _ => 0,
        };
        let mut node = bytes[at..value].to_vec();
        if depth == 3 && field != 0 {
            if kind != 1 {
                return None;
            }
            let brand = name
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            node[2..4].copy_from_slice(&((brand.len() / 2) as u16).to_le_bytes());
            node.extend(brand);
            *found |= field;
        } else {
            node.extend(&bytes[value..value_end]);
        }
        let mut child = value_end.next_multiple_of(4);
        while child + 6 <= end {
            node.resize(node.len().next_multiple_of(4), 0);
            let (child_end, built) = walk(bytes.get(..end)?, child, depth + 1, name, found)?;
            node.extend(built);
            child = child_end.next_multiple_of(4);
        }
        let length = u16::try_from(node.len()).ok()?;
        node[..2].copy_from_slice(&length.to_le_bytes());
        Some((end, node))
    }

    let mut found = 0;
    match walk(resource, 0, 0, name, &mut found) {
        Some((_, branded)) if found == 3 => Ok(branded),
        _ => Err(invalid("Phoenix version display fields are unavailable")),
    }
}

fn icon_image(icon: &[u8], width: u8, height: u8) -> Option<&[u8]> {
    let count = le16(icon, 4)? as usize;
    let entry = icon
        .get(6..6 + count * 16)?
        .as_chunks::<16>()
        .0
        .iter()
        .find(|entry| entry[..2] == [width, height])?;
    let len = le32(entry, 8)? as usize;
    let offset = le32(entry, 12)? as usize;
    icon.get(offset..offset.checked_add(len)?)
}

fn brand_resources(path: &Path, section: &[u8], name: &str, icon: &[u8]) -> io::Result<Vec<u8>> {
    let resources = Resources::open(path)?;
    let version = resources.bytes(16, 1)?;
    let group = resources.bytes(14, 1)?;
    let group_count = le16(group, 4).ok_or_else(|| invalid("missing Phoenix icon group"))? as usize;
    if group_count == 0 || group.len() != 6 + group_count * 14 {
        return Err(invalid("invalid Phoenix icon group"));
    }
    let lookup = |dir: u32, id: u32| {
        let dir = (dir & 0x7fff_ffff) as usize;
        let named = le16(section, dir + 12)? as usize;
        let ids = le16(section, dir + 14)? as usize;
        (named..named + ids)
            .map(|i| dir + 16 + i * 8)
            .find(|&at| le32(section, at) == Some(id))
            .and_then(|at| le32(section, at + 4))
    };
    let version_at = unique_offset(section, version)?;
    let (data, base) = lookup(0, 16)
        .and_then(|names| lookup(names, 1))
        .and_then(|langs| le32(section, (langs & 0x7fff_ffff) as usize + 20))
        .map(|data| data as usize)
        .filter(|&data| le32(section, data + 4) == Some(version.len() as u32))
        .and_then(|data| Some((data, (le32(section, data)? as usize).checked_sub(version_at)?)))
        .ok_or_else(|| invalid("missing Phoenix version resource entry"))?;
    let mut branded = section.to_vec();
    let mut spare = (0, 0);
    for entry in group[6..].as_chunks::<14>().0 {
        let id = le16(entry, 12).ok_or_else(|| invalid("missing Phoenix icon resource ID"))?;
        let stock = resources.bytes(3, id)?;
        let image =
            icon_image(icon, entry[0], entry[1]).ok_or_else(|| invalid("unsupported Phoenix icon dimensions"))?;
        if image.len() > stock.len() {
            return Err(invalid("the icon does not fit the Phoenix resource slot"));
        }
        let at = unique_offset(section, stock)?;
        branded[at..at + stock.len()].fill(0);
        branded[at..at + image.len()].copy_from_slice(image);
        let free = (at + image.len()).next_multiple_of(8);
        if at + stock.len() > free + spare.1 {
            spare = (free, at + stock.len() - free);
        }
    }
    let renamed = brand_version(version, name)?;
    let at = if renamed.len() <= version.len() {
        version_at
    } else if renamed.len() <= spare.1 {
        spare.0
    } else {
        return Err(invalid("the name does not fit the Phoenix resources"));
    };
    branded[version_at..version_at + version.len()].fill(0);
    branded[at..at + renamed.len()].copy_from_slice(&renamed);
    branded[data..data + 4].copy_from_slice(&((base + at) as u32).to_le_bytes());
    branded[data + 4..data + 8].copy_from_slice(&(renamed.len() as u32).to_le_bytes());
    Ok(branded)
}

struct Record<'a> {
    stamp: u32,
    offset: u64,
    original: &'a [u8],
    branded: &'a [u8],
}

impl<'a> Record<'a> {
    fn read(bytes: &'a [u8]) -> Option<Self> {
        if !bytes.starts_with(TAG) || !(20..=20 + 2 * MAX_SECTION).contains(&bytes.len()) {
            return None;
        }
        let stamp = le32(bytes, 4)?;
        let offset = u64::from_le_bytes(bytes.get(8..16)?.try_into().ok()?);
        let size = le32(bytes, 16)? as usize;
        if !(1..=MAX_SECTION).contains(&size) || bytes.len() != 20 + size * 2 {
            return None;
        }
        Some(Self {
            stamp,
            offset,
            original: &bytes[20..20 + size],
            branded: &bytes[20 + size..],
        })
    }

    fn save(&self, app: &Path) -> io::Result<()> {
        let temp = app.join("kittycord-branding.bak.new");
        let mut file = fs::OpenOptions::new().create_new(true).write(true).open(&temp)?;
        let result = (|| {
            file.write_all(TAG)?;
            file.write_all(&self.stamp.to_le_bytes())?;
            file.write_all(&self.offset.to_le_bytes())?;
            file.write_all(&(self.original.len() as u32).to_le_bytes())?;
            file.write_all(self.original)?;
            file.write_all(self.branded)?;
            file.sync_all()
        })();
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, app.join(RECORD)));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    fn owns(&self, stamp: u32, offset: u64, current: &[u8]) -> bool {
        self.stamp == stamp
            && self.offset == offset
            && self.original.len() == current.len()
            && current
                .iter()
                .zip(self.original.iter().zip(self.branded))
                .all(|(actual, (before, after))| actual == before || actual == after)
    }
}

fn saved(app: &Path) -> io::Result<Option<Vec<u8>>> {
    let record = match File::open(app.join(RECORD)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let mut bytes = Vec::new();
    record.take((21 + 2 * MAX_SECTION) as u64).read_to_end(&mut bytes)?;
    Record::read(&bytes).ok_or_else(|| invalid("invalid Kittycord branding backup"))?;
    Ok(Some(bytes))
}

fn replace_section(file: &mut File, offset: u64, bytes: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(super) fn install(app: &Path, path: &Path, brand: &Brand) -> io::Result<bool> {
    let Some((stamp, offset, current)) = resource_section(&mut File::open(path)?)? else {
        return Ok(false);
    };
    let open = || {
        let mut file = fs::OpenOptions::new().read(true).write(true).open(path)?;
        if !resource_section(&mut file)?.is_some_and(|(now_stamp, now_offset, now)| {
            (now_stamp, now_offset, now.as_slice()) == (stamp, offset, current.as_slice())
        }) {
            return Err(invalid("Phoenix changed during branding preparation"));
        }
        Ok(file)
    };
    let icon = match brand.image {
        Some(_) => brand.ico().map_err(io::Error::other)?,
        None => ICON.to_vec(),
    };
    let branded = brand_resources(path, &current, &brand.name, &icon)?;
    if branded == current {
        return Ok(true);
    }
    let record = Record {
        stamp,
        offset,
        original: &current,
        branded: &branded,
    };
    let mut file = open()?;
    fs::write(app.join(BRANDING_NAME), brand.name.as_bytes())?;
    if brand.image.is_some() {
        fs::write(app.join(BRANDING_ICON), icon)?;
    }
    record.save(app)?;
    if let Err(error) = replace_section(&mut file, offset, &branded) {
        replace_section(&mut file, offset, &current)?;
        return Err(error);
    }
    Ok(true)
}

pub(super) fn uninstall(app: &Path, file: &mut File) -> io::Result<()> {
    for name in [BRANDING_NAME, BRANDING_ICON] {
        if let Err(err) = fs::remove_file(app.join(name))
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(err);
        }
    }
    let Some(bytes) = saved(app)? else {
        return Ok(());
    };
    let record = Record::read(&bytes).ok_or_else(|| invalid("invalid Kittycord branding backup"))?;
    if let Some((stamp, offset, current)) = resource_section(file)?
        && stamp == record.stamp
    {
        if !record.owns(stamp, offset, &current) {
            return Err(invalid(
                "Phoenix resources changed since Kittycord branding was backed up",
            ));
        }
        replace_section(file, offset, record.original)?;
    }
    fs::remove_file(app.join(RECORD))
}
