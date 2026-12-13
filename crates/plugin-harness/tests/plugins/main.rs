//! Every plugin's own tests, each a module named after its plugin, with `_`
//! for `-`.
//!
//! They need `SUNBIRD_STAND_IN`, `SUNBIRD_EVENTS` and `SUNBIRD_PLUGINS`, as
//! [`plugin_harness::Paths::from_env`] reads them, which
//! `scripts/test-plugins.nu` sets up.

mod always_expand_roles;
mod always_super;
mod anonymise_file_names;
mod bigger_stream_preview;
mod block_keywords;
mod blur_nsfw;
mod call_timer;
mod clear_urls;
mod collapse_channels;
mod ctrl_enter_send;
mod dearrow;
mod desktop_themes;
mod disable_call_idle;
mod emoji_spam;
mod favorite_anything;
mod fix_embeds;
mod font_changer;
mod game_activity_toggle;
mod gif_names;
mod gif_paste;
mod gif_shuffle;
mod global_badges;
mod hide_composer_buttons;
mod ignore_calls;
mod member_count;
mod message_latency;
mod more_quick_reactions;
mod native_titlebar;
mod new_guild_settings;
mod no_accidental_calls;
mod no_ads;
mod no_animations;
mod no_blocked_messages;
mod no_f1;
mod no_haptics;
mod no_pending_count;
mod no_profile_themes;
mod no_reply_mention;
mod notification_volume;
mod no_telemetry;
mod questify;
mod quick_delete;
mod read_all;
mod reverse_image_search;
mod scroll_speed_fix;
mod send_and_forget;
mod send_timestamps;
mod server_list_indicators;
mod session_notifier;
mod show_me_your_name;
mod show_timeout_duration;
mod silent_message_toggle;
mod silent_typing;
mod spoiler_mode;
mod spotify_tweaks;
mod taptap;
mod text_replace;
mod translate;
mod typing_indicator;
mod unsuppress_embeds;
mod valid_user;
mod view_icons;
mod view_raw;
mod voice_indicator;
