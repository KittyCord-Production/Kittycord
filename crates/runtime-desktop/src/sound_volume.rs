//! The in-app sound volume the `sound-volume-<n>` tweak sets. The sound
//! player's entry goes through a shim that multiplies the volume argument by
//! the lowest volume any plugin holds, then jumps to the player with every
//! other register as Discord passed it. Voice, video and the media engine's
//! sounds keep their level.

use std::sync::atomic::{
   AtomicBool,
   AtomicU32,
   AtomicUsize,
   Ordering,
};

use phoenix_hook::image::Image;

/// The factor as `f32` bits, which the shim reads. 1.0 while no plugin holds
/// one, which leaves every volume exact.
static FACTOR: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());
static PLAY: AtomicUsize = AtomicUsize::new(0);
static HOOKED: AtomicBool = AtomicBool::new(false);

/// Hooks the sound player from [`crate::prepare`], before Discord's threads
/// run.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("sounds::play", || phoenix_sigs::locate::sounds::play(ix)) {
      Ok(play) => {
         // SAFETY: runs before Discord's threads, and the shim keeps the
         // player's ABI.
         let hooked =
            unsafe { crate::hook::<usize>(image, play, shim as *const () as usize, "sounds") };
         if let Some(trampoline) = hooked {
            PLAY.store(trampoline, Ordering::Release);
            HOOKED.store(true, Ordering::Release);
            log::info!("sound volume: hooked @ {play:#x}");
         }
      },
      Err(err) => log::warn!("sound volume: {err}, sounds keep their volume"),
   }
}

pub fn ready() -> bool {
   HOOKED.load(Ordering::Acquire)
}

/// Plays sounds at the lowest of `held`, each a percentage, or as Discord
/// does when it is empty.
pub fn set(held: impl IntoIterator<Item = u8>) {
   let lowest = held
      .into_iter()
      .min()
      .map_or(1.0, |percent| f32::from(percent.min(100)) / 100.0);
   FACTOR.store(lowest.to_bits(), Ordering::Release);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[unsafe(naked)]
extern "C" fn shim() {
   core::arch::naked_asm!(
      "mulss xmm3, dword ptr [rip + {factor}]",
      "jmp qword ptr [rip + {play}]",
      factor = sym FACTOR,
      play = sym PLAY,
   );
}

#[cfg(all(not(windows), target_arch = "x86_64"))]
#[unsafe(naked)]
extern "C" fn shim() {
   core::arch::naked_asm!(
      "mulss xmm0, dword ptr [rip + {factor}]",
      "jmp qword ptr [rip + {play}]",
      factor = sym FACTOR,
      play = sym PLAY,
   );
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[unsafe(naked)]
extern "C" fn shim() {
   core::arch::naked_asm!(
      "adrp x16, {factor}@PAGE",
      "ldr s16, [x16, {factor}@PAGEOFF]",
      "fmul s0, s0, s16",
      "adrp x16, {play}@PAGE",
      "ldr x16, [x16, {play}@PAGEOFF]",
      "br x16",
      factor = sym FACTOR,
      play = sym PLAY,
   );
}

#[cfg(all(any(target_os = "linux", windows), target_arch = "aarch64"))]
#[unsafe(naked)]
extern "C" fn shim() {
   core::arch::naked_asm!(
      "adrp x16, {factor}",
      "ldr s16, [x16, :lo12:{factor}]",
      "fmul s0, s0, s16",
      "adrp x16, {play}",
      "ldr x16, [x16, :lo12:{play}]",
      "br x16",
      factor = sym FACTOR,
      play = sym PLAY,
   );
}
