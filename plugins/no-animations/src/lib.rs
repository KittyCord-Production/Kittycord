#[derive(sunbird_sdk::Settings)]
#[expect(dead_code, reason = "the host reads these switches itself")]
struct Options {
   #[setting(
      key = "messageFade",
      title = "Message fade",
      description = "Show new and deleted messages immediately instead of fading them in and out",
      default = true,
      tweak = NoAnimationMessageFade
   )]
   message_fade: bool,
}

struct NoAnimations;

#[sunbird_sdk::plugin(
   platform: ["windows-x86_64", "linux-x86_64", "macos-x86_64"],
   settings: Options,
   grants: [],
   description: "Turns off various Discord animations (Desktop)",
   version: "0.1.0",
   author: "sin-ack",
)]
impl Plugin for NoAnimations {}
