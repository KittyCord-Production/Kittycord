#[derive(sunbird_sdk::Settings)]
#[expect(dead_code, reason = "the host reads these switches itself")]
struct Options {
   #[setting(
      key = "gift",
      title = "Hide Gift button",
      description = "Remove the Nitro Gift button from the chat composer",
      default = true,
      hide = "composer.gift"
   )]
   gift:  bool,
   #[setting(
      key = "voice",
      title = "Hide Voice Message button",
      description = "Remove the Record Voice Message button from the chat composer",
      default = false,
      hide = "Record Voice Message"
   )]
   voice: bool,
}

struct HideComposerButtons;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [],
   description: "Hides extra buttons in the message bar (Gift, Voice Message, etc.)",
   version: "1.1.0",
   author: "mantikafasi",
)]
impl Plugin for HideComposerButtons {}
