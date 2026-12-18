#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Handle;
        fn VirtualAlloc(addr: *const c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn VirtualProtect(addr: *const c_void, size: usize, new: u32, old: *mut u32) -> i32;
        fn FlushInstructionCache(process: Handle, addr: *const c_void, size: usize) -> i32;
        fn GetCurrentProcess() -> Handle;
    }

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const PAGE_EXECUTE_READWRITE: u32 = 0x40;

    pub fn host_image() -> Option<(usize, usize)> {
        // SAFETY: a null name asks for the process's own executable.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        if base == 0 {
            return None;
        }
        // PE32+: SizeOfImage is 0x38 into the optional header (0x18 past the PE sig).
        let e_lfanew = unsafe { std::ptr::read_unaligned((base + 0x3C) as *const u32) } as usize;
        let size = unsafe { std::ptr::read_unaligned((base + e_lfanew + 0x18 + 0x38) as *const u32) } as usize;
        (size != 0).then_some((base, size))
    }

    pub fn alloc_exec(size: usize) -> usize {
        // SAFETY: a fresh anonymous allocation.
        let p = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT_RESERVE, PAGE_EXECUTE_READWRITE) };
        p as usize
    }

    pub fn alloc_exec_at(at: usize, size: usize) -> bool {
        // SAFETY: fixed-address; VirtualAlloc returns null if already taken.
        let p = unsafe { VirtualAlloc(at as *const c_void, size, MEM_COMMIT_RESERVE, PAGE_EXECUTE_READWRITE) };
        !p.is_null()
    }

    #[allow(dead_code)]
    pub fn alloc_data_near(near: usize, size: usize) -> usize {
        super::alloc_exec_near(near, size)
    }

    /// # Safety
    ///
    /// `addr..addr + bytes.len()` must be mapped code.
    #[must_use]
    pub unsafe fn write_code(addr: usize, bytes: &[u8]) -> bool {
        let mut old = 0u32;
        if VirtualProtect(addr as *const c_void, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        crate::utils::image::with_literal_write(addr, bytes.len(), || {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
        });
        let mut ignored = 0u32;
        VirtualProtect(addr as *const c_void, bytes.len(), old, &mut ignored);
        FlushInstructionCache(GetCurrentProcess(), addr as *const c_void, bytes.len());
        true
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::{c_int, c_void};

    const PROT_READ: c_int = 0x1;
    const PROT_WRITE: c_int = 0x2;
    const PROT_EXEC: c_int = 0x4;
    const MAP_PRIVATE: c_int = 0x2;
    #[cfg(not(target_os = "macos"))]
    const MAP_ANONYMOUS: c_int = 0x20;
    #[cfg(target_os = "macos")]
    const MAP_ANONYMOUS: c_int = 0x1000;
    #[cfg(target_os = "macos")]
    const MAP_JIT: c_int = 0x800;
    #[cfg(not(target_os = "macos"))]
    const _SC_PAGESIZE: c_int = 30;

    static WRITE_CODE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(not(target_os = "macos"))]
    #[repr(C)]
    struct DlPhdrInfo {
        addr: usize,
        name: *const i8,
        phdr: *const Elf64Phdr,
        phnum: u16,
    }

    #[cfg(not(target_os = "macos"))]
    #[repr(C)]
    struct Elf64Phdr {
        p_type: u32,
        p_flags: u32,
        p_offset: u64,
        p_vaddr: u64,
        p_paddr: u64,
        p_filesz: u64,
        p_memsz: u64,
        p_align: u64,
    }

    #[cfg(not(target_os = "macos"))]
    const PT_LOAD: u32 = 1;

    #[cfg(not(target_os = "macos"))]
    const MAP_FIXED_NOREPLACE: c_int = 0x100000;

    unsafe extern "C" {
        #[cfg(not(target_os = "macos"))]
        fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
        #[cfg(not(target_os = "macos"))]
        fn sysconf(name: c_int) -> std::ffi::c_long;
        fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> c_int;
    }

    #[cfg(not(target_os = "macos"))]
    fn page_size() -> usize {
        static PAGE_SIZE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let cached = PAGE_SIZE.load(std::sync::atomic::Ordering::Relaxed);
        if cached != 0 {
            return cached;
        }
        // SAFETY: sysconf(_SC_PAGESIZE) is a standard POSIX query with no side effects.
        let raw = unsafe { sysconf(_SC_PAGESIZE) };
        let size = if raw > 0 && (raw as usize).is_power_of_two() {
            raw as usize
        } else {
            0x1000
        };
        PAGE_SIZE.store(size, std::sync::atomic::Ordering::Relaxed);
        size
    }

    #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
    unsafe fn flush_icache(addr: usize, len: usize) {
        if len == 0 {
            return;
        }
        let ctr: u64;
        core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags));
        let dmin = 4usize << ((ctr >> 16) & 0xf);
        let imin = 4usize << (ctr & 0xf);
        let end = addr.saturating_add(len);
        let mut p = addr & !(dmin - 1);
        while p < end {
            core::arch::asm!("dc cvau, {}", in(reg) p, options(nostack, preserves_flags));
            p += dmin;
        }
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        let mut p = addr & !(imin - 1);
        while p < end {
            core::arch::asm!("ic ivau, {}", in(reg) p, options(nostack, preserves_flags));
            p += imin;
        }
        core::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
    }

    #[cfg(not(target_os = "macos"))]
    unsafe extern "C" {
        fn dl_iterate_phdr(
            callback: extern "C" fn(*mut DlPhdrInfo, usize, *mut c_void) -> c_int,
            data: *mut c_void,
        ) -> c_int;
    }

    // The first object dl_iterate_phdr reports is the main executable. Report its
    // load bias and the end of its last PT_LOAD. Image reads the mapped ranges
    // from the ELF header, so a PT_LOAD must map that header at the bias.
    #[cfg(not(target_os = "macos"))]
    extern "C" fn first_object(info: *mut DlPhdrInfo, _size: usize, data: *mut c_void) -> c_int {
        // SAFETY: the loader hands us a valid info record and phdr array.
        unsafe {
            let info = &*info;
            let (mut end, mut header) = (0, false);
            for i in 0..info.phnum as usize {
                let ph = &*info.phdr.add(i);
                if ph.p_type == PT_LOAD {
                    end = end.max((ph.p_vaddr + ph.p_memsz) as usize);
                    header |= ph.p_offset == 0 && ph.p_vaddr == 0;
                }
            }
            if header {
                *(data as *mut (usize, usize)) = (info.addr, end);
            }
        }
        // Stop after the first object.
        1
    }

    #[cfg(not(target_os = "macos"))]
    pub fn host_image() -> Option<(usize, usize)> {
        let mut span = (0usize, 0usize);
        // SAFETY: standard dl_iterate_phdr call with our callback and out slot.
        unsafe { dl_iterate_phdr(first_object, &mut span as *mut _ as *mut c_void) };
        (span.1 != 0).then_some(span)
    }

    #[cfg(target_os = "macos")]
    #[repr(C)]
    struct MachHeader64 {
        magic: u32,
        cputype: i32,
        cpusubtype: i32,
        filetype: u32,
        ncmds: u32,
        sizeofcmds: u32,
        flags: u32,
        reserved: u32,
    }

    #[cfg(target_os = "macos")]
    #[repr(C)]
    struct SegmentCommand64 {
        cmd: u32,
        cmdsize: u32,
        segname: [u8; 16],
        vmaddr: u64,
        vmsize: u64,
        fileoff: u64,
        filesize: u64,
        maxprot: i32,
        initprot: i32,
        nsects: u32,
        flags: u32,
    }

    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_header(index: u32) -> *const MachHeader64;
        fn _dyld_get_image_vmaddr_slide(index: u32) -> isize;
        static mach_task_self_: u32;
        fn mach_vm_protect(task: u32, addr: u64, size: u64, set_maximum: i32, prot: c_int) -> c_int;
        fn pthread_jit_write_protect_np(enabled: c_int);
        fn sys_icache_invalidate(start: *mut c_void, len: usize);
    }

    #[cfg(target_os = "macos")]
    static JIT: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

    #[cfg(target_os = "macos")]
    pub fn host_image() -> Option<(usize, usize)> {
        const LC_SEGMENT_64: u32 = 0x19;
        const MH_MAGIC_64: u32 = 0xfeed_facf;
        const MH_EXECUTE: u32 = 2;
        // With DYLD_INSERT_LIBRARIES, dyld places inserted dylibs before the main
        // executable in the image list, so index 0 is not guaranteed to be the host.
        // SAFETY: dyld reports valid Mach-O headers for 0.._dyld_image_count(), and
        // each image's load commands lie right after its header.
        unsafe {
            let count = _dyld_image_count();
            let (header, slide) = (0..count).find_map(|index| {
                let header = _dyld_get_image_header(index);
                if header.is_null() || (*header).magic != MH_MAGIC_64 || (*header).filetype != MH_EXECUTE {
                    return None;
                }
                Some((header, _dyld_get_image_vmaddr_slide(index) as usize))
            })?;
            let ncmds = (*header).ncmds;
            let sizeofcmds = (*header).sizeofcmds as usize;
            let cmds_start = (header as *const u8).add(std::mem::size_of::<MachHeader64>());
            let mut offset = 0usize;
            let (mut lo, mut hi) = (usize::MAX, 0usize);
            for _ in 0..ncmds {
                if sizeofcmds.saturating_sub(offset) < 8 {
                    break;
                }
                let cmd_ptr = cmds_start.add(offset);
                let [cmd, cmdsize_u32] = std::ptr::read_unaligned(cmd_ptr as *const [u32; 2]);
                let cmdsize = cmdsize_u32 as usize;
                if cmdsize < 8 || cmdsize > sizeofcmds - offset {
                    break;
                }
                if cmd == LC_SEGMENT_64 && cmdsize >= std::mem::size_of::<SegmentCommand64>() {
                    let seg = &*(cmd_ptr as *const SegmentCommand64);
                    if !seg.segname.starts_with(b"__PAGEZERO") {
                        lo = lo.min(seg.vmaddr as usize);
                        if let Some(end) = (seg.vmaddr as usize).checked_add(seg.vmsize as usize) {
                            hi = hi.max(end);
                        }
                    }
                }
                offset += cmdsize;
            }
            (hi > lo).then(|| (lo.wrapping_add(slide), hi - lo))
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn alloc_exec(size: usize) -> usize {
        // SAFETY: a fresh anonymous mapping.
        let p = unsafe {
            mmap(
                std::ptr::null_mut(),
                size,
                PROT_READ | PROT_WRITE | PROT_EXEC,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if p as isize == -1 { 0 } else { p as usize }
    }

    // Apple silicon only maps W+X with MAP_JIT; write into it through write_code.
    #[cfg(target_os = "macos")]
    pub fn alloc_exec(size: usize) -> usize {
        // SAFETY: a fresh anonymous mapping.
        let p = unsafe {
            mmap(
                std::ptr::null_mut(),
                size,
                PROT_READ | PROT_WRITE | PROT_EXEC,
                MAP_PRIVATE | MAP_ANONYMOUS | MAP_JIT,
                -1,
                0,
            )
        };
        if p as isize == -1 {
            return 0;
        }
        JIT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((p as usize, p as usize + size));
        p as usize
    }

    // No MAP_FIXED_NOREPLACE on macOS, and hardened runtime bars RWX anyway.
    // Try an unhinted allocation first, then probe address hints within +/-3GB
    // so AArch64 `adrp` (+/-4GB) still reaches `near`.
    #[cfg(target_os = "macos")]
    fn alloc_macos_near(near: usize, size: usize, exec: bool) -> usize {
        const STEP: usize = 0x0400_0000; // 64 MiB
        const RANGE: usize = 0xC000_0000; // 3 GiB (< +/-4 GiB adrp range)
        let prot = if exec {
            PROT_READ | PROT_WRITE | PROT_EXEC
        } else {
            PROT_READ | PROT_WRITE
        };
        let flags = if exec {
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_JIT
        } else {
            MAP_PRIVATE | MAP_ANONYMOUS
        };
        let record = |p: usize| {
            if exec {
                JIT.lock().unwrap_or_else(|e| e.into_inner()).push((p, p + size));
            }
            p
        };
        let in_range = |p: usize| p.abs_diff(near) <= RANGE;
        // SAFETY: fresh anonymous mapping without MAP_FIXED never clobbers existing mappings.
        let first = unsafe { mmap(std::ptr::null_mut(), size, prot, flags, -1, 0) };
        if first as isize != -1 {
            if in_range(first as usize) {
                return record(first as usize);
            }
            unsafe { munmap(first, size) };
        }
        let base = near & !0x3fff;
        for i in 1..=(RANGE / STEP) {
            for cand in [base.wrapping_add(i * STEP), base.saturating_sub(i * STEP)] {
                if cand == 0 || !in_range(cand) {
                    continue;
                }
                // SAFETY: hint-only mmap without MAP_FIXED.
                let p = unsafe { mmap(cand as *mut c_void, size, prot, flags, -1, 0) };
                if p as isize == -1 {
                    continue;
                }
                if in_range(p as usize) {
                    return record(p as usize);
                }
                unsafe { munmap(p, size) };
            }
        }
        if exec { alloc_exec(size) } else { 0 }
    }

    #[cfg(target_os = "macos")]
    pub fn alloc_exec_near(near: usize, size: usize) -> usize {
        alloc_macos_near(near, size, true)
    }

    // Directly writable RW data within +/-3GB of `near` (no MAP_JIT write-protect trap on Apple silicon).
    #[cfg(target_os = "macos")]
    #[allow(dead_code)]
    pub fn alloc_data_near(near: usize, size: usize) -> usize {
        alloc_macos_near(near, size, false)
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(dead_code)]
    pub fn alloc_data_near(near: usize, size: usize) -> usize {
        super::alloc_exec_near(near, size)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn alloc_exec_at(at: usize, size: usize) -> bool {
        // SAFETY: NOREPLACE means the kernel never clobbers an existing
        // mapping; a different return address means the slot was taken.
        let p = unsafe {
            mmap(
                at as *mut c_void,
                size,
                PROT_READ | PROT_WRITE | PROT_EXEC,
                MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        if p as usize != at && p as isize != -1 {
            // SAFETY: unmapping the mapping we just created elsewhere.
            unsafe { munmap(p, size) };
        }
        p as usize == at
    }

    // x86 keeps I/D caches coherent; aarch64 requires an explicit I/D cache flush after the write.
    /// # Safety
    ///
    /// `addr..addr + bytes.len()` must be mapped code.
    #[cfg(not(target_os = "macos"))]
    #[must_use]
    pub unsafe fn write_code(addr: usize, bytes: &[u8]) -> bool {
        let _guard = WRITE_CODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let page = page_size();
        let start = addr & !(page - 1);
        let Some(end) = addr.checked_add(bytes.len()) else {
            return false;
        };
        let len = (end - start).div_ceil(page) * page;
        if mprotect(start as *mut c_void, len, PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
        #[cfg(target_arch = "aarch64")]
        flush_icache(addr, bytes.len());
        mprotect(start as *mut c_void, len, PROT_READ | PROT_EXEC) == 0
    }

    // No W+X outside MAP_JIT: VM_PROT_COPY maps a private RW copy, executable again after the restore.
    /// # Safety
    ///
    /// `addr..addr + bytes.len()` must be mapped code.
    #[cfg(target_os = "macos")]
    #[must_use]
    pub unsafe fn write_code(addr: usize, bytes: &[u8]) -> bool {
        const VM_PROT_READ: c_int = 0x1;
        const VM_PROT_WRITE: c_int = 0x2;
        const VM_PROT_EXECUTE: c_int = 0x4;
        const VM_PROT_COPY: c_int = 0x10;
        let _guard = WRITE_CODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(end) = addr.checked_add(bytes.len()) else {
            return false;
        };
        let jit = JIT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|&(lo, hi)| lo <= addr && end <= hi);
        let ok = if jit {
            pthread_jit_write_protect_np(0);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
            pthread_jit_write_protect_np(1);
            true
        } else {
            let (task, len) = (mach_task_self_, bytes.len() as u64);
            if mach_vm_protect(task, addr as u64, len, 0, VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY) != 0 {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
            mach_vm_protect(task, addr as u64, len, 0, VM_PROT_READ | VM_PROT_EXECUTE) == 0
        };
        sys_icache_invalidate(addr as *mut c_void, bytes.len());
        ok
    }
}

pub use imp::{alloc_data_near, alloc_exec, host_image, write_code};

#[cfg(target_os = "macos")]
pub use imp::alloc_exec_near;

// A rip-relative operand relocated into the memory still reaches from this far.
#[cfg(not(target_os = "macos"))]
const REACH: usize = 0x7000_0000;
#[cfg(not(target_os = "macos"))]
const GRAN: usize = 0x10000;

// The addresses to try for memory near `near`, stepping away from it in both directions.
// Nothing inside `taken` is free, so from an address inside it the walk starts past its edges.
#[cfg(not(target_os = "macos"))]
fn candidates_near(near: usize, taken: Option<(usize, usize)>) -> impl Iterator<Item = usize> {
    let (below, above) = match taken {
        Some((base, size)) if (base..base.saturating_add(size)).contains(&near) => {
            (base.saturating_sub(1), base.saturating_add(size))
        }
        Some(_) | None => (near, near),
    };
    let (lo, hi) = (near.saturating_sub(REACH), near.saturating_add(REACH));
    (0..(2 * REACH / GRAN))
        .flat_map(move |i| {
            [
                (below & !(GRAN - 1)).wrapping_sub(i * GRAN),
                (above.saturating_add(GRAN - 1) & !(GRAN - 1)).wrapping_add(i * GRAN),
            ]
        })
        .filter(move |&cand| lo <= cand && cand <= hi && cand != 0)
}

#[cfg(not(target_os = "macos"))]
pub fn alloc_exec_near(near: usize, size: usize) -> usize {
    candidates_near(near, host_image())
        .find(|&at| imp::alloc_exec_at(at, size))
        .unwrap_or_else(|| alloc_exec(size))
}

/// Ask the platform allocator to return freed/reclaimable magazines to the OS immediately.
pub fn release_memory_pressure() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: NULL relieves pressure across all malloc zones; goal=0 reclaims empty magazines.
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}

/// Whether `addr` could be an 8-byte aligned user-space pointer: above the first 64 KiB, below 2^48.
#[inline]
pub fn is_plausible_ptr(addr: usize) -> bool {
    (0x10000..0x0001_0000_0000_0000).contains(&addr) && (addr & 7) == 0
}

#[cfg(test)]
mod pointer_tests {
    use super::is_plausible_ptr;

    #[test]
    fn takes_aligned_user_space_addresses_and_refuses_the_rest() {
        assert!(is_plausible_ptr(0x10000));
        assert!(is_plausible_ptr(0x7ff6_1234_5678));
        assert!(is_plausible_ptr(0xffff_ffff_fff8));
        assert!(!is_plausible_ptr(0));
        assert!(!is_plausible_ptr(0xfff8));
        assert!(!is_plausible_ptr(0x7ff6_1234_5674));
        assert!(!is_plausible_ptr(0x0001_0000_0000_0000));
        assert!(!is_plausible_ptr(0xffff_8000_0000_0000));
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    #[cfg(not(target_os = "macos"))]
    const IMAGE: (usize, usize) = (0x1_4000_0000, 0x1dc0_8000);

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn near_candidates_alternate_down_and_up_and_skip_zero() {
        use super::candidates_near;
        for taken in [None, Some(IMAGE)] {
            assert_eq!(
                candidates_near(0x1_0000_8000, taken).take(4).collect::<Vec<_>>(),
                [0x1_0000_0000, 0x1_0001_0000, 0xFFFF_0000, 0x1_0002_0000]
            );
        }
        assert_eq!(candidates_near(0x8000, None).next(), Some(0x10000));
        assert!(candidates_near(0x8000, None).all(|candidate| candidate != 0));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn near_candidates_from_inside_the_image_are_all_outside_it() {
        use super::{REACH, candidates_near};
        let near = IMAGE.0 + 0x9a7_e600;
        assert_eq!(
            candidates_near(near, Some(IMAGE)).take(4).collect::<Vec<_>>(),
            [0x1_3fff_0000, 0x1_5dc1_0000, 0x1_3ffe_0000, 0x1_5dc2_0000]
        );
        let mut candidates = 0;
        for at in candidates_near(near, Some(IMAGE)) {
            candidates += 1;
            assert!(at < IMAGE.0 || at >= IMAGE.0 + IMAGE.1, "{at:#x}");
            assert!(at.abs_diff(near) <= REACH, "{at:#x}");
        }
        assert_eq!(candidates, 0x6658 + 0x5be7);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn near_candidates_start_at_the_first_boundaries_outside_the_image() {
        use super::candidates_near;
        let first = |near, image| candidates_near(near, Some(image)).take(2).collect::<Vec<_>>();
        assert_eq!(
            first(0x1_4000_8010, (0x1_4000_8000, 0x1000)),
            [0x1_4000_0000, 0x1_4001_0000]
        );
        assert_eq!(
            first(0x1_4000_0000, (0x1_4000_0000, 0x2_0000)),
            [0x1_3fff_0000, 0x1_4002_0000]
        );
        assert_eq!(
            first(0x1_4001_ffff, (0x1_4000_0000, 0x2_0000)),
            [0x1_3fff_0000, 0x1_4002_0000]
        );
        assert_eq!(
            first(0x1_4002_0000, (0x1_4000_0000, 0x2_0000)),
            [0x1_4002_0000, 0x1_4002_0000]
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn memory_near_code_of_the_image_is_outside_it_within_reach_and_its_own() {
        use super::{REACH, alloc_exec_near, host_image};
        let (base, size) = host_image().unwrap();
        let near = base + size / 2;
        let (first, second) = (alloc_exec_near(near, 0x210), alloc_exec_near(near, 128));
        for at in [first, second] {
            assert!(at != 0 && (at < base || at >= base + size), "{at:#x}");
            assert!(at.abs_diff(near) <= REACH, "{at:#x}");
        }
        assert!(first.abs_diff(second) >= 0x1000);
        // SAFETY: the first is a fresh mapping of 128 bytes and more, the second of 0x210.
        unsafe {
            assert!(super::write_code(second, &[0x90; 128]));
            std::ptr::write_bytes(first as *mut u8, 0xCC, 0x210);
            assert_eq!((*(first as *const u8), *(second as *const u8)), (0xCC, 0x90));
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn host_image_returns_the_main_macho_executable() {
        let (base, size) = super::host_image().expect("host_image");
        assert!(size > 0);
        // SAFETY: host_image returns the mapped Mach-O header of the running executable.
        let header = unsafe { std::slice::from_raw_parts(base as *const u8, 16) };
        assert_eq!(&header[0..4], &0xfeed_facfu32.to_le_bytes());
        assert_eq!(&header[12..16], &2u32.to_le_bytes(), "expected MH_EXECUTE");
    }

    #[test]
    fn write_code_patches_host_text_page() {
        #[inline(never)]
        extern "C" fn target() -> u32 {
            0x1111
        }
        let addr = target as *const () as usize;
        // SAFETY: reading and writing back the exact same instruction word in our own __TEXT.
        unsafe {
            let orig = *(addr as *const [u8; 4]);
            assert!(
                super::write_code(addr, &orig),
                "mach_vm_protect(VM_PROT_COPY) on __TEXT failed"
            );
            assert_eq!(std::hint::black_box(target as extern "C" fn() -> u32)(), 0x1111);
        }
    }
}
