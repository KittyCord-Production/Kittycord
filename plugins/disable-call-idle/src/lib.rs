#[derive(sunbird_sdk::Settings)]
#[expect(dead_code, reason = "the host reads these switches itself")]
struct Options {
   #[setting(
      key = "dmCall",
      title = "Stay in DM calls alone",
      description = "Discord leaves a DM call after 3 minutes with nobody else in it",
      default = true,
      tweak = KeepDmCalls
   )]
   dm_call:   bool,
   #[setting(
      key = "guildAfk",
      title = "Skip the server AFK timeout",
      description = "Discord moves idle members to the AFK channel or disconnects them",
      default = true,
      tweak = NoAfkMove
   )]
   guild_afk: bool,
}

struct DisableCallIdle;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [],
   description: "Stops Discord from leaving a DM call after 3 minutes alone and from moving or disconnecting idle members for server AFK (Desktop)",
   version: "0.2.0",
   author: "catboysense",
)]
impl Plugin for DisableCallIdle {}
