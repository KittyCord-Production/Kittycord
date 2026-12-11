#[derive(sunbird_sdk::Settings)]
#[expect(dead_code, reason = "the host reads these switches itself")]
struct Options {
   #[setting(
      key = "friendRequests",
      title = "Hide friend requests count",
      description = "On the Home button, the Friends row and the inbox's Friends tab",
      default = true,
      tweak = HideFriendRequestCount
   )]
   friend_requests:  bool,
   #[setting(
      key = "messageRequests",
      title = "Hide message requests count",
      description = "On the Home button and the Message Requests row, which still shows while \
                     there are requests",
      default = true,
      tweak = HideMessageRequestCount
   )]
   message_requests: bool,
}

struct NoPendingCount;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [],
   description: "Hides the badge counts of incoming friend requests and message requests (Desktop)",
   version: "0.2.0",
   author: "0Allu",
)]
impl Plugin for NoPendingCount {}
