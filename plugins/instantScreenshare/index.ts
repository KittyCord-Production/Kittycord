import { sendGatewayPayload } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, PermissionStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const SOURCE_KEY = "preferredSource";

const settings = definePluginSettings({
    streamMedia: {
        type: OptionType.COMPONENT,
        description: "Media source to stream (resets to main screen if not found)",
        render(): Equicord.UiNode {
            const current = Storage.get<string>(SOURCE_KEY, "screen:0");
            const presets = [
                { label: "Primary Display (screen:0)", value: "screen:0" },
                { label: "Secondary Display (screen:1)", value: "screen:1" },
                { label: "Active Window (window:0)", value: "window:0" },
                ...(settings.store.includeVideoDevices
                    ? [{ label: "Video Input / Capture Device (camera:0)", value: "camera:0" }]
                    : []),
            ];
            if (current && !presets.some(p => p.value === current)) {
                presets.push({ label: `Custom (${current})`, value: current });
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Media source to stream", description: "Resets to main screen if not found" },
                    {
                        type: "select",
                        id: "source-preset",
                        value: presets.some(p => p.value === current) ? current : "screen:0",
                        options: presets,
                        action: "set-source",
                    },
                    {
                        type: "input",
                        id: "source-id",
                        value: current,
                        placeholder: "screen:0",
                        action: "set-source",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-source" && typeof value === "string") {
                Storage.set(SOURCE_KEY, value.trim() || "screen:0");
            }
        },
    },
    includeVideoDevices: {
        type: OptionType.BOOLEAN,
        description: "Include video input devices (cameras, capture cards) in the source list",
        default: false,
    },
    autoMute: {
        type: OptionType.BOOLEAN,
        description: "Automatically mute your microphone when joining a voice channel",
        default: false,
    },
    autoDeafen: {
        type: OptionType.BOOLEAN,
        description: "Automatically deafen when joining a voice channel (also mutes you)",
        default: false,
    },
    instantScreenshare: {
        type: OptionType.BOOLEAN,
        description: "Enables automatic screenshare feature",
        default: true,
    },
    keybindScreenshare: {
        type: OptionType.BOOLEAN,
        description: "Screenshare by keybind in discord keybind settings",
        restartNeeded: true,
        default: false,
    },
    focusDiscord: {
        type: OptionType.BOOLEAN,
        description: "Only start screenshare with keybind when Discord is focused",
        default: true,
    },
    toolboxManagement: {
        type: OptionType.BOOLEAN,
        description: "Enable/Disable Instant Screenshare",
        default: true,
        hidden: true,
    },
});

let lastChannelId: string | null = null;
let hasStreamed = false;
let isStreaming = false;
let streamKey: string | null = null;

function triggerStreamCreate(guildId: string | null, channelId: string): void {
    const type = guildId ? "guild" : "call";
    sendGatewayPayload(18, {
        type,
        guild_id: guildId ?? null,
        channel_id: channelId,
        preferred_region: null,
    });
    hasStreamed = true;
}

definePlugin({
    name: "InstantScreenshare",
    description: "Instantly screenshare when joining a voice channel with support for desktop sources, windows, and video input devices (cameras, capture cards)",
    tags: ["Media", "Voice"],
    authors: [Devs.HAHALOSAH, Devs.thororen, EquicordDevs.mart],
    settings,

    toolboxActions: {
        "Instant Screenshare"() {
            settings.store.toolboxManagement = !settings.store.toolboxManagement;
            showToast?.(
                `Instant Screenshare ${settings.store.toolboxManagement ? "Enabled" : "Disabled"}`,
                "success",
            );
        },
    },

    start() {
        lastChannelId = null;
        hasStreamed = false;
        isStreaming = false;
        streamKey = null;
    },

    stop() {
        lastChannelId = null;
        hasStreamed = false;
        isStreaming = false;
        streamKey = null;
    },

    gateway: {
        STREAM_CREATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (typeof data?.stream_key === "string" && (!me?.id || data.stream_key.endsWith(`:${me.id}`))) {
                streamKey = data.stream_key;
                isStreaming = true;
            }
        },
        STREAM_DELETE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (
                typeof data?.stream_key === "string"
                && (data.stream_key === streamKey || (me?.id && data.stream_key.endsWith(`:${me.id}`)))
            ) {
                streamKey = null;
                isStreaming = false;
            }
        },
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (!me?.id || data?.user_id !== me.id) return;

            const channelId: string | null = data.channel_id ?? null;
            const guildId: string | null = data.guild_id ?? null;

            if (!channelId) {
                lastChannelId = null;
                hasStreamed = false;
                isStreaming = false;
                streamKey = null;
                return;
            }

            if (channelId === lastChannelId && hasStreamed) return;
            lastChannelId = channelId;

            // Upstream skips Stage channels (channel type 13)
            const channel = ChannelStore.getChannel(channelId);
            if (channel?.type === 13 || (channel && channel.type !== 1 && channel.type !== 3 && !PermissionStore.can(PermissionsBits.STREAM, channel))) return;

            if (!settings.store.instantScreenshare || !settings.store.toolboxManagement) return;

            if (settings.store.autoDeafen && !data.self_deaf) {
                sendGatewayPayload(4, {
                    guild_id: guildId,
                    channel_id: channelId,
                    self_mute: true,
                    self_deaf: true,
                });
            } else if (settings.store.autoMute && !data.self_mute) {
                sendGatewayPayload(4, {
                    guild_id: guildId,
                    channel_id: channelId,
                    self_mute: true,
                    self_deaf: Boolean(data.self_deaf),
                });
            }

            if (isStreaming && streamKey && streamKey.endsWith(`:${me.id}`)) return;
            triggerStreamCreate(guildId, channelId);
            showToast?.("InstantScreenshare: started stream in voice channel");
        },
    },
});
