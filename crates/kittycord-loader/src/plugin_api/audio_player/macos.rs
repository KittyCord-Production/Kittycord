use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::Status;

type Id = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Id;
    fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[cfg(not(target_arch = "x86_64"))]
use objc_msgSend as objc_msgSend_stret;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVAudioTimePitchAlgorithmTimeDomain: Id;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMTimeMakeWithSeconds(seconds: f64, timescale: i32) -> CMTime;
    fn CMTimeGetSeconds(time: CMTime) -> f64;
}

const ITEM_READY: isize = 1;
const ITEM_FAILED: isize = 2;
const TIMESCALE: i32 = 1_000_000;
const END_TOLERANCE: f64 = 0.05;

macro_rules! send {
    ($object:expr, $selector:literal, $result:ty $(, $value:expr => $kind:ty)*) => {
        send!(objc_msgSend, $object, $selector, $result $(, $value => $kind)*)
    };
    ($send:ident, $object:expr, $selector:literal, $result:ty $(, $value:expr => $kind:ty)*) => {{
        let send: unsafe extern "C" fn(Id, Id $(, $kind)*) -> $result = std::mem::transmute($send as *const ());
        send($object, sel_registerName($selector.as_ptr()) $(, $value)*)
    }};
}

struct Pool(*mut c_void);

impl Pool {
    fn new() -> Pool {
        // SAFETY: popped on the same thread when this drops.
        Pool(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: the matching push ran on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

pub struct Player {
    player: Id,
    speed: f64,
    looping: bool,
    paused: bool,
}

// SAFETY: one thread at a time uses the player.
unsafe impl Send for Player {}

impl Player {
    pub fn open(path: &Path) -> Result<Player, String> {
        let _pool = Pool::new();
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|err| err.to_string())?;
        // SAFETY: the selectors take these arguments, and the player is retained until it drops.
        unsafe {
            let path = send!(
                objc_getClass(c"NSString".as_ptr()),
                c"stringWithUTF8String:",
                Id,
                path.as_ptr() => *const c_char
            );
            let url = send!(objc_getClass(c"NSURL".as_ptr()), c"fileURLWithPath:", Id, path => Id);
            let player = send!(objc_getClass(c"AVPlayer".as_ptr()), c"alloc", Id);
            let player = send!(player, c"initWithURL:", Id, url => Id);
            if player.is_null() {
                return Err("AVFoundation could not open the audio".to_owned());
            }
            send!(player, c"setAutomaticallyWaitsToMinimizeStalling:", (), false => bool);
            let item = send!(player, c"currentItem", Id);
            send!(item, c"setAudioTimePitchAlgorithm:", (), AVAudioTimePitchAlgorithmTimeDomain => Id);
            Ok(Player {
                player,
                speed: 1.0,
                looping: false,
                paused: true,
            })
        }
    }

    pub fn status(&mut self) -> Status {
        let _pool = Pool::new();
        // SAFETY: the player is retained, and the text is copied before the pool drops it.
        unsafe {
            let item = send!(self.player, c"currentItem", Id);
            match send!(item, c"status", isize) {
                ITEM_READY => Status::Ready,
                ITEM_FAILED => {
                    let error = send!(item, c"error", Id);
                    let text = send!(error, c"localizedDescription", Id);
                    let text = send!(text, c"UTF8String", *const c_char);
                    Status::Failed(if text.is_null() {
                        "AVFoundation could not play the audio".to_owned()
                    } else {
                        CStr::from_ptr(text).to_string_lossy().into_owned()
                    })
                }
                _ => Status::Loading,
            }
        }
    }

    pub fn play(&mut self) {
        if self.ended() {
            self.seek(0.0);
        }
        self.paused = false;
        // SAFETY: the player is retained. A rate above zero plays.
        unsafe { send!(self.player, c"setRate:", (), self.speed as f32 => f32) };
    }

    pub fn pause(&mut self) {
        self.paused = true;
        // SAFETY: the player is retained.
        unsafe { send!(self.player, c"pause", ()) };
    }

    pub fn seek(&mut self, time: f64) {
        // SAFETY: the player is retained, and the structs have the layout of CMTime.
        unsafe {
            let (time, exact) = (
                CMTimeMakeWithSeconds(time, TIMESCALE),
                CMTimeMakeWithSeconds(0.0, TIMESCALE),
            );
            send!(
                self.player,
                c"seekToTime:toleranceBefore:toleranceAfter:",
                (),
                time => CMTime,
                exact => CMTime,
                exact => CMTime
            );
        }
    }

    pub fn set_volume(&mut self, volume: f64) {
        // SAFETY: the player is retained.
        unsafe { send!(self.player, c"setVolume:", (), volume as f32 => f32) };
    }

    pub fn set_muted(&mut self, muted: bool) {
        // SAFETY: the player is retained.
        unsafe { send!(self.player, c"setMuted:", (), muted => bool) };
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
        if !self.paused && !self.ended() {
            // SAFETY: the player is retained.
            unsafe { send!(self.player, c"setRate:", (), speed as f32 => f32) };
        }
    }

    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub fn time(&self) -> f64 {
        // SAFETY: the player is retained, and the struct has the layout of CMTime.
        unsafe { CMTimeGetSeconds(send!(objc_msgSend_stret, self.player, c"currentTime", CMTime)) }
    }

    pub fn duration(&self) -> f64 {
        let _pool = Pool::new();
        // SAFETY: the player is retained, and the struct has the layout of CMTime.
        unsafe {
            let item = send!(self.player, c"currentItem", Id);
            CMTimeGetSeconds(send!(objc_msgSend_stret, item, c"duration", CMTime))
        }
    }

    pub fn ended(&mut self) -> bool {
        // SAFETY: the player is retained.
        let rate = unsafe { send!(self.player, c"rate", f32) };
        let ended = !self.paused && rate == 0.0 && self.time() + END_TOLERANCE >= self.duration();
        if ended && self.looping {
            self.seek(0.0);
            // SAFETY: the player is retained.
            unsafe { send!(self.player, c"setRate:", (), self.speed as f32 => f32) };
            return false;
        }
        ended
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _pool = Pool::new();
        // SAFETY: nothing uses the player after this.
        unsafe {
            send!(self.player, c"pause", ());
            send!(self.player, c"release", ());
        }
    }
}
