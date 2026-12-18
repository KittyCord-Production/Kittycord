use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;

use super::Status;

type Object = *mut c_void;

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> Object;
    fn dlsym(library: Object, name: *const c_char) -> Object;
}

const RTLD_NOW: c_int = 2;
const STATE_NULL: c_int = 1;
const STATE_PAUSED: c_int = 3;
const STATE_PLAYING: c_int = 4;
const STATE_CHANGE_SUCCESS: c_int = 1;
const FORMAT_TIME: c_int = 3;
const SEEK_FLUSH_ACCURATE: c_int = 1 | 2;
const SEEK_NONE: c_int = 0;
const SEEK_SET: c_int = 1;
const MESSAGE_EOS: c_int = 1;
const MESSAGE_ERROR: c_int = 2;
const FLAG_AUDIO: c_int = 2;
const SECOND: f64 = 1e9;

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}

// A GstMiniObject comes first.
#[repr(C)]
struct Message {
    object: [usize; 8],
    kind: c_int,
}

macro_rules! library {
    ($($name:ident: $kind:ty,)*) => {
        struct Gst {
            $($name: $kind,)*
        }

        fn load() -> Result<Gst, String> {
            // SAFETY: the library stays loaded and the functions have the types GStreamer documents.
            unsafe {
                let library = dlopen(c"libgstreamer-1.0.so.0".as_ptr(), RTLD_NOW);
                if library.is_null() {
                    return Err("GStreamer is not installed".to_owned());
                }
                Ok(Gst {
                    $($name: {
                        let name = CString::new(stringify!($name)).unwrap_or_default();
                        let found = dlsym(library, name.as_ptr());
                        if found.is_null() {
                            return Err(format!("GStreamer has no {}", stringify!($name)));
                        }
                        std::mem::transmute::<Object, $kind>(found)
                    },)*
                })
            }
        }
    };
}

library! {
    gst_init_check: unsafe extern "C" fn(*mut c_int, *mut c_void, *mut *mut GError) -> c_int,
    gst_element_factory_make: unsafe extern "C" fn(*const c_char, *const c_char) -> Object,
    gst_parse_bin_from_description: unsafe extern "C" fn(*const c_char, c_int, *mut *mut GError) -> Object,
    gst_bin_get_by_name: unsafe extern "C" fn(Object, *const c_char) -> Object,
    gst_filename_to_uri: unsafe extern "C" fn(*const c_char, *mut *mut GError) -> *mut c_char,
    gst_element_set_state: unsafe extern "C" fn(Object, c_int) -> c_int,
    gst_element_get_state: unsafe extern "C" fn(Object, *mut c_int, *mut c_int, u64) -> c_int,
    gst_element_seek: unsafe extern "C" fn(Object, f64, c_int, c_int, c_int, i64, c_int, i64) -> c_int,
    gst_element_query_position: unsafe extern "C" fn(Object, c_int, *mut i64) -> c_int,
    gst_element_query_duration: unsafe extern "C" fn(Object, c_int, *mut i64) -> c_int,
    gst_element_get_bus: unsafe extern "C" fn(Object) -> Object,
    gst_bus_timed_pop_filtered: unsafe extern "C" fn(Object, u64, c_int) -> *mut Message,
    gst_message_parse_error: unsafe extern "C" fn(*mut Message, *mut *mut GError, *mut *mut c_char),
    gst_mini_object_unref: unsafe extern "C" fn(*mut Message),
    gst_object_unref: unsafe extern "C" fn(Object),
    g_object_set: unsafe extern "C" fn(Object, *const c_char, ...),
    g_error_free: unsafe extern "C" fn(*mut GError),
    g_free: unsafe extern "C" fn(*mut c_void),
}

fn gst() -> Result<&'static Gst, String> {
    static LOADED: OnceLock<Result<Gst, String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let gst = load()?;
            // SAFETY: GStreamer takes null for no arguments, and starting it twice is fine.
            let started =
                unsafe { (gst.gst_init_check)(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
            if started == 0 {
                return Err("GStreamer could not start".to_owned());
            }
            Ok(gst)
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub struct Player {
    gst: &'static Gst,
    playbin: Object,
    volume: Object,
    bus: Object,
    speed: f64,
    looping: bool,
    ended: bool,
    failed: Option<String>,
}

// SAFETY: GStreamer elements may be used from any thread.
unsafe impl Send for Player {}

impl Player {
    pub fn open(path: &Path) -> Result<Player, String> {
        let gst = gst()?;
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|err| err.to_string())?;
        let none = std::ptr::null_mut::<c_void>();
        // SAFETY: every object is checked before its use, and playbin takes the filter over.
        unsafe {
            let playbin = (gst.gst_element_factory_make)(c"playbin".as_ptr(), std::ptr::null());
            // Without the soft volume flag the volume of playbin would be the stream volume of the sound server.
            let filter = (gst.gst_parse_bin_from_description)(
                c"volume name=volume ! scaletempo".as_ptr(),
                1,
                std::ptr::null_mut(),
            );
            if playbin.is_null() || filter.is_null() {
                for object in [playbin, filter] {
                    if !object.is_null() {
                        (gst.gst_object_unref)(object);
                    }
                }
                return Err("the GStreamer base and good plugins are not installed".to_owned());
            }
            let uri = (gst.gst_filename_to_uri)(path.as_ptr(), std::ptr::null_mut());
            (gst.g_object_set)(playbin, c"uri".as_ptr(), uri, none);
            (gst.g_free)(uri.cast());
            (gst.g_object_set)(playbin, c"flags".as_ptr(), FLAG_AUDIO, none);
            let volume = (gst.gst_bin_get_by_name)(filter, c"volume".as_ptr());
            (gst.g_object_set)(playbin, c"audio-filter".as_ptr(), filter, none);
            let player = Player {
                gst,
                playbin,
                volume,
                bus: (gst.gst_element_get_bus)(playbin),
                speed: 1.0,
                looping: false,
                ended: false,
                failed: None,
            };
            (gst.gst_element_set_state)(playbin, STATE_PAUSED);
            Ok(player)
        }
    }

    fn read_bus(&mut self) {
        // SAFETY: the player holds the bus, and the message and error are freed once.
        unsafe {
            loop {
                let message = (self.gst.gst_bus_timed_pop_filtered)(self.bus, 0, MESSAGE_ERROR | MESSAGE_EOS);
                if message.is_null() {
                    break;
                }
                if (*message).kind == MESSAGE_ERROR {
                    let mut error = std::ptr::null_mut();
                    (self.gst.gst_message_parse_error)(message, &mut error, std::ptr::null_mut());
                    self.failed = Some(CStr::from_ptr((*error).message).to_string_lossy().into_owned());
                    (self.gst.g_error_free)(error);
                } else if self.looping {
                    self.seek(0.0);
                } else {
                    self.ended = true;
                }
                (self.gst.gst_mini_object_unref)(message);
            }
        }
    }

    pub fn status(&mut self) -> Status {
        self.read_bus();
        if let Some(error) = self.failed.clone() {
            return Status::Failed(error);
        }
        // SAFETY: the player holds the element.
        let reached =
            unsafe { (self.gst.gst_element_get_state)(self.playbin, std::ptr::null_mut(), std::ptr::null_mut(), 0) };
        if reached == STATE_CHANGE_SUCCESS {
            Status::Ready
        } else {
            Status::Loading
        }
    }

    pub fn play(&mut self) {
        if std::mem::take(&mut self.ended) {
            self.seek(0.0);
        }
        // SAFETY: the player holds the element.
        unsafe { (self.gst.gst_element_set_state)(self.playbin, STATE_PLAYING) };
    }

    pub fn pause(&mut self) {
        // SAFETY: the player holds the element.
        unsafe { (self.gst.gst_element_set_state)(self.playbin, STATE_PAUSED) };
    }

    pub fn seek(&mut self, time: f64) {
        self.ended = false;
        // SAFETY: the player holds the element.
        unsafe {
            (self.gst.gst_element_seek)(
                self.playbin,
                self.speed,
                FORMAT_TIME,
                SEEK_FLUSH_ACCURATE,
                SEEK_SET,
                (time * SECOND) as i64,
                SEEK_NONE,
                -1,
            );
        }
    }

    pub fn set_volume(&mut self, volume: f64) {
        // SAFETY: the player holds the element, and the list ends in a null.
        unsafe { (self.gst.g_object_set)(self.volume, c"volume".as_ptr(), volume, std::ptr::null_mut::<c_void>()) };
    }

    pub fn set_muted(&mut self, muted: bool) {
        // SAFETY: the player holds the element, and the list ends in a null.
        unsafe {
            (self.gst.g_object_set)(
                self.volume,
                c"mute".as_ptr(),
                c_int::from(muted),
                std::ptr::null_mut::<c_void>(),
            );
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        if speed != self.speed {
            self.speed = speed;
            let ended = self.ended;
            self.seek(self.time());
            self.ended = ended;
        }
    }

    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub fn time(&self) -> f64 {
        let mut time = 0;
        // SAFETY: the player holds the element.
        unsafe { (self.gst.gst_element_query_position)(self.playbin, FORMAT_TIME, &mut time) };
        time as f64 / SECOND
    }

    pub fn duration(&self) -> f64 {
        let mut duration = 0;
        // SAFETY: the player holds the element.
        unsafe { (self.gst.gst_element_query_duration)(self.playbin, FORMAT_TIME, &mut duration) };
        duration as f64 / SECOND
    }

    pub fn ended(&mut self) -> bool {
        self.read_bus();
        self.ended
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: nothing uses the objects after this.
        unsafe {
            (self.gst.gst_element_set_state)(self.playbin, STATE_NULL);
            for object in [self.bus, self.volume, self.playbin] {
                (self.gst.gst_object_unref)(object);
            }
        }
    }
}
