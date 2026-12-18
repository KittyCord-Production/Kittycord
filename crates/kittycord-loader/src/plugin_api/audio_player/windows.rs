use std::ffi::{CStr, c_void};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;

use super::Status;

#[repr(C)]
#[derive(PartialEq)]
struct Guid(u32, u16, u16, [u8; 8]);

const CLASS_FACTORY: Guid = Guid(
    0xb44392da,
    0x499b,
    0x446b,
    [0xa4, 0xcb, 0x00, 0x5f, 0xea, 0xd0, 0xe6, 0xd5],
);
const IID_CLASS_FACTORY: Guid = Guid(
    0x4d645ace,
    0x26aa,
    0x4688,
    [0x9b, 0xe1, 0xdf, 0x35, 0x16, 0x99, 0x0b, 0x93],
);
const IID_UNKNOWN: Guid = Guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_NOTIFY: Guid = Guid(
    0xfee7c112,
    0xe776,
    0x42b5,
    [0x9b, 0xbf, 0x00, 0x48, 0x52, 0x4e, 0x2b, 0xd5],
);
const ENGINE_CALLBACK: Guid = Guid(
    0xc60381b8,
    0x83a4,
    0x41f8,
    [0xa3, 0xd0, 0xde, 0x05, 0x07, 0x68, 0x49, 0xa9],
);

const IID_ENGINE_EX: Guid = Guid(
    0x83015ead,
    0xb1e6,
    0x40d0,
    [0xa9, 0x8a, 0x37, 0x14, 0x5f, 0xfe, 0x1a, 0xd1],
);
const IID_MEDIA_SOURCE: Guid = Guid(
    0x279a808d,
    0xaec7,
    0x40c8,
    [0x9c, 0x6b, 0xa6, 0xb4, 0x92, 0xc7, 0x8a, 0x66],
);
const MAJOR_TYPE: Guid = Guid(
    0x48eba18e,
    0xf8c9,
    0x4687,
    [0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f],
);
const SUBTYPE: Guid = Guid(
    0xf7e34c9a,
    0x42e8,
    0x4714,
    [0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5],
);
const CHANNELS: Guid = Guid(
    0x37e48bf5,
    0x645e,
    0x4c5b,
    [0x89, 0xde, 0xad, 0xa9, 0xe2, 0x9b, 0x69, 0x6a],
);
const SAMPLE_RATE: Guid = Guid(
    0x5faeeae7,
    0x0290,
    0x4c31,
    [0x9e, 0x8a, 0xc5, 0x34, 0xf6, 0x8d, 0x9d, 0xba],
);
const AUDIO: Guid = Guid(
    0x73647561,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);
const FLOAT: Guid = Guid(
    0x00000003,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);

const MF_VERSION: u32 = 0x0002_0070;
const CLSCTX_INPROC_SERVER: u32 = 1;
const AUDIO_ONLY: u32 = 1;
const NOTIFY_STABLE_STATE: u32 = 1008;
const HAVE_CURRENT_DATA: u16 = 2;
// A media source, read, whatever the extension says, from the Web Media Extensions too.
const RESOLVE: u32 = 0x1 | 0x10000 | 0x10 | 0x400;
const FIRST_AUDIO_STREAM: u32 = 0xffff_fffd;
const END_OF_STREAM: u32 = 2;
const READ_ERROR: u32 = 1;
const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;

const MOST_DECODED: usize = 256 << 20;

const QUERY_INTERFACE: usize = 0;
const GET_UINT32: usize = 7;
const SET_GUID: usize = 24;
const SET_UNKNOWN: usize = 27;
const CREATE_FROM_URL: usize = 3;
const READER_GET_TYPE: usize = 6;
const READER_SET_TYPE: usize = 7;
const READ_SAMPLE: usize = 9;
const SAMPLE_TO_BUFFER: usize = 41;
const BUFFER_LOCK: usize = 3;
const BUFFER_UNLOCK: usize = 4;
const FACTORY_CREATE_INSTANCE: usize = 3;
const RELEASE: usize = 2;
const GET_ERROR: usize = 3;
const ERROR_CODE: usize = 3;
const ERROR_EXTENDED_CODE: usize = 4;
const SET_SOURCE: usize = 6;
const GET_READY_STATE: usize = 14;
const GET_CURRENT_TIME: usize = 16;
const SET_CURRENT_TIME: usize = 17;
const GET_DURATION: usize = 19;
const SET_DEFAULT_PLAYBACK_RATE: usize = 22;
const SET_PLAYBACK_RATE: usize = 24;
const IS_ENDED: usize = 27;
const SET_LOOP: usize = 31;
const PLAY: usize = 32;
const PAUSE: usize = 33;
const SET_MUTED: usize = 35;
const SET_VOLUME: usize = 37;
const SHUTDOWN: usize = 42;
const SET_SOURCE_FROM_BYTE_STREAM: usize = 45;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
    fn SetEvent(event: *mut c_void) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoCreateInstance(
        class: *const Guid,
        outer: *mut c_void,
        context: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "shlwapi")]
unsafe extern "system" {
    fn SHCreateMemStream(bytes: *const u8, len: u32) -> *mut c_void;
}

#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SysAllocString(text: *const u16) -> *mut u16;
    fn SysFreeString(text: *mut u16);
}

macro_rules! call {
    ($object:expr, $slot:expr, $result:ty $(, $value:expr => $kind:ty)*) => {{
        let object: *mut c_void = $object;
        let method = *(*(object as *const *const usize)).add($slot);
        let method: extern "system" fn(*mut c_void $(, $kind)*) -> $result = std::mem::transmute(method);
        method(object $(, $value)*)
    }};
}

#[repr(C)]
struct Notify {
    vtable: &'static NotifyVtable,
}

#[repr(C)]
struct NotifyVtable {
    query_interface: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
    event: extern "system" fn(*mut c_void, u32, usize, u32) -> i32,
}

// The engine wants a callback object. The player is polled, so one static object serves them all.
static NOTIFY: Notify = Notify {
    vtable: &NotifyVtable {
        query_interface,
        add_ref: static_count,
        release: static_count,
        event,
    },
};

extern "system" fn query_interface(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    // SAFETY: COM passes a valid interface id and a place for the result.
    unsafe {
        if *iid == IID_UNKNOWN || *iid == IID_NOTIFY {
            *out = this;
            0
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

extern "system" fn static_count(_: *mut c_void) -> u32 {
    1
}

extern "system" fn event(_: *mut c_void, event: u32, first: usize, _: u32) -> i32 {
    if event == NOTIFY_STABLE_STATE {
        // SAFETY: for this event the first argument is an event handle the engine waits on.
        unsafe { SetEvent(first as *mut c_void) };
    }
    0
}

fn failed(what: &str, code: i32) -> String {
    format!("{what} failed with {code:#010x}")
}

struct Com(*mut c_void);

impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this holds one reference.
            unsafe { call!(self.0, RELEASE, u32) };
        }
    }
}

fn create(what: &str, run: impl FnOnce(*mut *mut c_void) -> i32) -> Result<Com, String> {
    let mut object = std::ptr::null_mut();
    match run(&mut object) {
        0.. if !object.is_null() => Ok(Com(object)),
        code => Err(failed(what, code)),
    }
}

#[derive(Clone)]
struct MediaFoundation {
    create_attributes: extern "system" fn(*mut *mut c_void, u32) -> i32,
    create_media_type: extern "system" fn(*mut *mut c_void) -> i32,
    create_byte_stream: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    create_resolver: extern "system" fn(*mut *mut c_void) -> i32,
    create_reader: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32,
}

// Windows N has no Media Foundation until the Media Feature Pack is installed, so it cannot be a load time import.
#[allow(clippy::missing_transmute_annotations)]
fn media_foundation() -> Result<MediaFoundation, String> {
    static LOADED: OnceLock<Result<MediaFoundation, String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
            let find = |library: &str, name: &CStr| {
                let library: Vec<u16> = library.encode_utf16().chain([0]).collect();
                // SAFETY: both names end in a zero, and the library stays loaded.
                let found = unsafe {
                    let module = LoadLibraryExW(library.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                    if module.is_null() {
                        module
                    } else {
                        GetProcAddress(module, name.as_ptr().cast())
                    }
                };
                if found.is_null() {
                    Err("the Media Feature Pack for Windows is not installed".to_owned())
                } else {
                    Ok(found)
                }
            };
            // SAFETY: the exports have the types the Windows SDK documents.
            unsafe {
                let startup: extern "system" fn(u32, u32) -> i32 =
                    std::mem::transmute(find("mfplat.dll", c"MFStartup")?);
                let code = startup(MF_VERSION, 0);
                if code < 0 {
                    return Err(failed("starting Media Foundation", code));
                }
                Ok(MediaFoundation {
                    create_attributes: std::mem::transmute(find("mfplat.dll", c"MFCreateAttributes")?),
                    create_media_type: std::mem::transmute(find("mfplat.dll", c"MFCreateMediaType")?),
                    create_byte_stream: std::mem::transmute(find("mfplat.dll", c"MFCreateMFByteStreamOnStream")?),
                    create_resolver: std::mem::transmute(find("mf.dll", c"MFCreateSourceResolver")?),
                    create_reader: std::mem::transmute(find(
                        "mfreadwrite.dll",
                        c"MFCreateSourceReaderFromMediaSource",
                    )?),
                })
            }
        })
        .clone()
}

// The Ogg source of Windows never plays faster than 1x and cannot loop, so Ogg is played as decoded samples.
fn decode(mf: &MediaFoundation, path: &[u16]) -> Result<Vec<u8>, String> {
    let what = "decoding the audio";
    // SAFETY: the slots and types match mfreadwrite.h and mfobjects.h, a buffer is read only while it is locked.
    unsafe {
        let resolver = create(what, |out| (mf.create_resolver)(out))?;
        let mut kind = 0u32;
        let resolved = create(
            what,
            |out| call!(resolver.0, CREATE_FROM_URL, i32, path.as_ptr() => *const u16, RESOLVE => u32, std::ptr::null_mut() => *mut c_void, &mut kind => *mut u32, out => *mut *mut c_void),
        )?;
        let source = create(
            what,
            |out| call!(resolved.0, QUERY_INTERFACE, i32, &IID_MEDIA_SOURCE => *const Guid, out => *mut *mut c_void),
        )?;
        let reader = create(what, |out| (mf.create_reader)(source.0, std::ptr::null_mut(), out))?;
        let wanted = create(what, |out| (mf.create_media_type)(out))?;
        call!(wanted.0, SET_GUID, i32, &MAJOR_TYPE => *const Guid, &AUDIO => *const Guid);
        call!(wanted.0, SET_GUID, i32, &SUBTYPE => *const Guid, &FLOAT => *const Guid);
        let code = call!(reader.0, READER_SET_TYPE, i32, FIRST_AUDIO_STREAM => u32, std::ptr::null_mut() => *mut u32, wanted.0 => *mut c_void);
        if code < 0 {
            return Err(failed(what, code));
        }
        let format = create(
            what,
            |out| call!(reader.0, READER_GET_TYPE, i32, FIRST_AUDIO_STREAM => u32, out => *mut *mut c_void),
        )?;
        let (mut channels, mut rate) = (0u32, 0u32);
        call!(format.0, GET_UINT32, i32, &CHANNELS => *const Guid, &mut channels => *mut u32);
        call!(format.0, GET_UINT32, i32, &SAMPLE_RATE => *const Guid, &mut rate => *mut u32);

        let mut wav = vec![0; 44];
        loop {
            let (mut flags, mut sample) = (0u32, std::ptr::null_mut());
            let code = call!(reader.0, READ_SAMPLE, i32, FIRST_AUDIO_STREAM => u32, 0 => u32, std::ptr::null_mut() => *mut u32, &mut flags => *mut u32, std::ptr::null_mut() => *mut i64, &mut sample => *mut *mut c_void);
            let sample = Com(sample);
            if code < 0 || flags & READ_ERROR != 0 {
                return Err(failed(what, code));
            }
            if !sample.0.is_null() {
                let buffer = create(
                    what,
                    |out| call!(sample.0, SAMPLE_TO_BUFFER, i32, out => *mut *mut c_void),
                )?;
                let (mut bytes, mut len) = (std::ptr::null_mut(), 0u32);
                let code = call!(buffer.0, BUFFER_LOCK, i32, &mut bytes => *mut *mut u8, std::ptr::null_mut() => *mut u32, &mut len => *mut u32);
                if code < 0 {
                    return Err(failed(what, code));
                }
                wav.extend_from_slice(std::slice::from_raw_parts(bytes, len as usize));
                call!(buffer.0, BUFFER_UNLOCK, i32);
            }
            if wav.len() > MOST_DECODED {
                return Err("the audio is too long".to_owned());
            }
            if flags & END_OF_STREAM != 0 {
                break;
            }
        }
        let size = wav.len() as u32;
        let frame = channels * 4;
        let mut header = Vec::with_capacity(44);
        header.extend_from_slice(b"RIFF");
        header.extend_from_slice(&(size - 8).to_le_bytes());
        header.extend_from_slice(b"WAVEfmt ");
        header.extend_from_slice(&16u32.to_le_bytes());
        header.extend_from_slice(&3u16.to_le_bytes());
        header.extend_from_slice(&(channels as u16).to_le_bytes());
        header.extend_from_slice(&rate.to_le_bytes());
        header.extend_from_slice(&(rate * frame).to_le_bytes());
        header.extend_from_slice(&(frame as u16).to_le_bytes());
        header.extend_from_slice(&32u16.to_le_bytes());
        header.extend_from_slice(b"data");
        header.extend_from_slice(&(size - 44).to_le_bytes());
        wav[..44].copy_from_slice(&header);
        Ok(wav)
    }
}

pub struct Player {
    engine: Com,
}

// SAFETY: the media engine is free threaded.
unsafe impl Send for Player {}

impl Player {
    pub fn open(path: &Path) -> Result<Player, String> {
        // SAFETY: plain COM setup for a thread of ours.
        unsafe { CoInitializeEx(std::ptr::null_mut(), 0) };
        let mf = media_foundation()?;
        let url: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut magic = [0; 4];
        std::fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut magic))
            .map_err(|err| err.to_string())?;
        // SAFETY: the slots and types match mfmediaengine.h, and the callback is static.
        unsafe {
            let what = "creating the media engine";
            let factory = create(what, |out| {
                CoCreateInstance(
                    &CLASS_FACTORY,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_CLASS_FACTORY,
                    out,
                )
            })?;
            let attributes = create(what, |out| (mf.create_attributes)(out, 1))?;
            call!(attributes.0, SET_UNKNOWN, i32, &ENGINE_CALLBACK => *const Guid, &NOTIFY => *const Notify);
            let engine = create(
                what,
                |out| call!(factory.0, FACTORY_CREATE_INSTANCE, i32, AUDIO_ONLY => u32, attributes.0 => *mut c_void, out => *mut *mut c_void),
            )?;
            let player = Player { engine };
            let url = SysAllocString(url.as_ptr());
            let code = if &magic == b"OggS" {
                let wav = decode(
                    &mf,
                    std::slice::from_raw_parts(url, path.as_os_str().encode_wide().count() + 1),
                );
                wav.and_then(|wav| {
                    let memory = Com(SHCreateMemStream(wav.as_ptr(), wav.len() as u32));
                    let stream = create(what, |out| (mf.create_byte_stream)(memory.0, out))?;
                    let engine = create(
                        what,
                        |out| call!(player.engine.0, QUERY_INTERFACE, i32, &IID_ENGINE_EX => *const Guid, out => *mut *mut c_void),
                    )?;
                    Ok(call!(engine.0, SET_SOURCE_FROM_BYTE_STREAM, i32, stream.0 => *mut c_void, url => *mut u16))
                })
            } else {
                Ok(call!(player.engine.0, SET_SOURCE, i32, url => *mut u16))
            };
            SysFreeString(url);
            match code? {
                0.. => Ok(player),
                code => Err(failed("opening the audio", code)),
            }
        }
    }

    pub fn status(&mut self) -> Status {
        // SAFETY: the engine lives as long as self, and the error object is released after it was read.
        unsafe {
            let mut error = std::ptr::null_mut();
            call!(self.engine.0, GET_ERROR, i32, &mut error => *mut *mut c_void);
            if !error.is_null() {
                let error = Com(error);
                let code = call!(error.0, ERROR_CODE, u16);
                let detail = call!(error.0, ERROR_EXTENDED_CODE, i32);
                return Status::Failed(format!(
                    "Windows could not play the audio (error {code}, {detail:#010x})"
                ));
            }
            if call!(self.engine.0, GET_READY_STATE, u16) >= HAVE_CURRENT_DATA {
                Status::Ready
            } else {
                Status::Loading
            }
        }
    }

    pub fn play(&mut self) {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, PLAY, i32) };
    }

    pub fn pause(&mut self) {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, PAUSE, i32) };
    }

    pub fn seek(&mut self, time: f64) {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, SET_CURRENT_TIME, i32, time => f64) };
    }

    pub fn set_volume(&mut self, volume: f64) {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, SET_VOLUME, i32, volume => f64) };
    }

    pub fn set_muted(&mut self, muted: bool) {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, SET_MUTED, i32, i32::from(muted) => i32) };
    }

    pub fn set_speed(&mut self, speed: f64) {
        // SAFETY: the engine lives as long as self.
        unsafe {
            call!(self.engine.0, SET_DEFAULT_PLAYBACK_RATE, i32, speed => f64);
            call!(self.engine.0, SET_PLAYBACK_RATE, i32, speed => f64);
        }
    }

    pub fn set_looping(&mut self, looping: bool) {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, SET_LOOP, i32, i32::from(looping) => i32) };
    }

    pub fn time(&self) -> f64 {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, GET_CURRENT_TIME, f64) }
    }

    pub fn duration(&self) -> f64 {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, GET_DURATION, f64) }
    }

    pub fn ended(&mut self) -> bool {
        // SAFETY: the engine lives as long as self.
        unsafe { call!(self.engine.0, IS_ENDED, i32) != 0 }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: nothing uses the engine after this.
        unsafe { call!(self.engine.0, SHUTDOWN, i32) };
    }
}
