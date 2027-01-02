pub mod advanced_permissions;
pub mod alt_krisp_switch;
pub mod always_expand_profiles;
pub mod always_expand_roles;
pub mod always_trust;
pub mod anonymise_file_names;
pub mod auto_zipper;
pub mod better_activities;
pub mod better_folders;
pub mod better_gif_picker;
pub mod better_upload_button;
pub mod block_krisp;
pub mod blur_nsfw;
pub mod bypass_pin_prompt;
pub mod call_buttons;
pub mod cleaner_channel_groups;
pub mod clickable_roles;
pub mod color_sighted;
pub mod composer_gift;
#[cfg(windows)]
pub mod ctrl_q;
pub mod declared;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod declutter;
pub mod disable_call_idle;
pub mod div_id;
pub mod dm_tag;
pub mod font_loader;
pub mod force_owner_crown;
pub mod forward;
pub mod gate;
pub mod gateway;
pub mod gif_paste;
#[cfg(any(test, target_os = "linux"))]
pub mod global_shortcuts;
pub mod guild_afk;
#[cfg(windows)]
pub mod krisp;
pub mod limitless_screenshare;
pub(crate) mod locate;
#[cfg(target_os = "macos")]
pub mod macos_appkit;
pub mod message_alerts;
pub mod message_fade;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod messages;
pub mod mic_loopback_tester;
pub mod middle_click_tweaks;
pub mod native_audio;
pub mod never_pause_previews;
pub mod no_mosaic;
pub mod no_role_headers;
pub mod no_rpc;
pub mod no_typing_animation;
pub mod open_channel;
pub mod plain_folder_icon;
pub mod quick_reactions;
pub mod relaunch;
pub mod repatch;
pub mod sidebar;
pub mod spotify;
pub mod streaming_codec_disabler;
pub mod super_reactions;
#[cfg(windows)]
pub mod text_gamma;
#[cfg(any(windows, target_os = "macos"))]
pub mod typing;
pub mod unlimited_accounts;
pub mod unlocked_avatar_zoom;
pub mod volume_booster;
