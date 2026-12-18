import { sendGatewayPayload } from "@api/Gateway";
import { addMemberListItem, updateMemberListItem } from "@api/MemberList";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore, UserStore, VoiceStateStore } from "@api/Stores";
import { EquicordDevs, PermissionsBits } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    showChatButton: { type: OptionType.BOOLEAN, default: true, description: "Whether you want to display the chat button", restartNeeded: true },
    showMuteButton: { type: OptionType.BOOLEAN, default: true, description: "Whether you want to display the mute button", restartNeeded: true },
    showDeafenButton: { type: OptionType.BOOLEAN, default: true, description: "Whether you want to display the deafen button", restartNeeded: true },
    muteSoundboard: { type: OptionType.BOOLEAN, default: true, description: "Toggles their soundboard upon clicking deafen button." },
    disableVideo: { type: OptionType.BOOLEAN, default: true, description: "Toggles their video upon clicking deafen button." },
    useServer: { type: OptionType.BOOLEAN, description: "Use server mute/deafen instead of local when you have permission.", default: false, disabled() { return !this.store.showMuteButton && !this.store.showDeafenButton; } },
    serverSelf: { type: OptionType.BOOLEAN, description: "Deafen / Mute yourself on the server when using mute/deafen.", default: false, disabled() { return !this.store.useServer && !this.store.showMuteButton && !this.store.showDeafenButton; } },
    showButtonsSelf: {
        type: OptionType.SELECT,
        description: "Whether you want to display buttons for your own user. Same functionality as other button(s) except it'll open DMs panel and mute/deafen for yourself upon clicking button(s).",
        restartNeeded: true,
        options: [
            { label: "Display", value: "display", default: true },
            { label: "Hide", value: "hide" },
            { label: "Disable", value: "disable" },
        ],
    },
    whichNameToShow: {
        type: OptionType.SELECT,
        description: "Choose whether to show nickname or username in tooltip.",
        options: [
            { label: "Both", value: "both", default: true },
            { label: "Global Name", value: "global" },
            { label: "Username", value: "username" },
        ],
    },
    buttonPosition: {
        type: OptionType.SELECT,
        description: "Choose where to place voice buttons in the voice user row.",
        options: [
            { label: "Left", value: "left", default: true },
            { label: "Right", value: "right" },
        ],
        onChange(value) {
            if (removeSlot) updateMemberListItem("voice-buttons", { buttonPosition: value });
        },
    },
});

let removeSlot: (() => void) | null = null;

definePlugin({
    name: "VoiceButtons",
    description: "Quickly DM, mute, or deafen any user right from the voice-call panel.",
    tags: ["Servers", "Utility", "Voice"],
    authors: [EquicordDevs.nicola02nb, EquicordDevs.omaw],
    settings,

    start() {
        const buttons: Equicord.UiNode[] = [];
        if (settings.store.showChatButton) {
            buttons.push({ type: "button", id: "chat", label: "Chat", tooltip: "Open DMs", icon: "icons/Chat.svg", variant: "secondary", size: "small", action: "chat" });
        }
        if (settings.store.showMuteButton) {
            buttons.push({ type: "button", id: "mute", label: "Mute", tooltip: "Mute / Unmute", icon: "icons/MicrophoneSlash.svg", variant: "secondary", size: "small", action: "mute" });
        }
        if (settings.store.showDeafenButton) {
            buttons.push({ type: "button", id: "deafen", label: "Deafen", tooltip: "Deafen / Undeafen", icon: "icons/HeadphonesSlash.svg", variant: "secondary", size: "small", action: "deafen" });
        }
        if (!buttons.length) return;
        removeSlot = addMemberListItem("voice-buttons", {
            header: true,
            icon: "icons/Microphone.svg",
            label: "Voice Actions",
            tooltip: "Quickly DM, mute, or deafen voice participants",
            buttonPosition: settings.store.buttonPosition,
            node: { type: "row", gap: 4, wrap: true, children: buttons },
            async onClick(event) {
                const me = UserStore.getCurrentUser();
                const targetId = event.userId;
                if (!targetId) {
                    showToast?.("Select a voice participant first.", "info");
                    return;
                }
                const self = targetId === me?.id;
                if (self && settings.store.showButtonsSelf !== "display") return;
                const user = UserStore.getUser(targetId);
                const globalName = user?.global_name;
                const username = user?.username;
                const handle = username ? `@${username}` : targetId;
                const displayName = settings.store.whichNameToShow === "global"
                    ? globalName || handle
                    : settings.store.whichNameToShow === "both" && globalName
                        ? `${globalName} / ${handle}`
                        : handle;

                if (event.action === "chat") {
                    if (self) {
                        openExternal?.("https://discord.com/channels/@me");
                        return;
                    }
                    try {
                        const { body } = await RestAPI.post<{ id: string }>({
                            url: "/users/@me/channels",
                            body: { recipient_id: targetId },
                        });
                        if (body?.id) openExternal?.(`https://discord.com/channels/@me/${body.id}`);
                    } catch {
                        showToast?.(`Could not open a DM with ${displayName}.`, "danger");
                    }
                    return;
                }
                if (event.action !== "mute" && event.action !== "deafen") return;
                const state = VoiceStateStore.getVoiceStateForUser(targetId);
                if (!state?.channel_id) {
                    showToast?.(`${displayName} is not in a tracked voice channel.`, "info");
                    return;
                }

                const deafen = event.action === "deafen";
                const channel = ChannelStore.getChannel(state.channel_id);
                const guildId = state.guild_id || channel?.guild_id;
                const canUseServer = Boolean(guildId && settings.store.useServer && PermissionStore.can(deafen ? PermissionsBits.DEAFEN_MEMBERS : PermissionsBits.MUTE_MEMBERS, channel) && (!self || settings.store.serverSelf));
                if (self && !canUseServer) {
                    const nextDeaf = deafen
                        ? !state.self_deaf
                        : (state.self_mute ? false : Boolean(state.self_deaf));
                    const nextMute = deafen
                        ? nextDeaf
                        : !state.self_mute;
                    sendGatewayPayload(4, {
                        guild_id: state.guild_id ?? null,
                        channel_id: state.channel_id,
                        self_mute: nextMute,
                        self_deaf: nextDeaf,
                    });
                    return;
                }

                if (!canUseServer || !guildId) {
                    showToast?.("Local participant audio controls are available in Discord's voice menu.", "info");
                    return;
                }
                const next = !(deafen ? state.deaf : state.mute);
                const verb = deafen ? (next ? "Deafen" : "Undeafen") : (next ? "Mute" : "Unmute");
                confirmAction({
                    title: `Server ${verb}`,
                    body: displayName,
                    confirmText: verb,
                    onConfirm() {
                        void RestAPI.patch({
                            url: `/guilds/${guildId}/members/${targetId}`,
                            body: deafen ? { deaf: next } : { mute: next },
                        }).catch(() => showToast?.(`Could not update voice state for ${displayName}.`, "danger"));
                    },
                });
            },
        });
    },

    stop() {
        removeSlot?.();
        removeSlot = null;
    },
});
