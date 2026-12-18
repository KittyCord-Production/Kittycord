import { addMessagePopoverButton } from "@api/MessagePopover";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const settings = definePluginSettings({
    findInServer: {
        description: "Attempt to find emoji of same name in server before using ID in settings (useful if no nitro)",
        type: OptionType.BOOLEAN,
        default: true,
    },
    emojiName: {
        description: "Emoji name (default (from Kittycord Server): husk)",
        type: OptionType.STRING,
        default: "husk",
    },
    emojiID: {
        description: "Emoji ID (default (from Kittycord Server): 1026532993923293184)",
        type: OptionType.BIGINT,
        default: 1026532993923293184n,
    },
});

function resolveHuskEmoji(channelId: string): { name: string; id: string; } {
    const wantedName = (settings.store.emojiName || "husk").trim();
    const fallbackId = String(settings.store.emojiID ?? "1026532993923293184").trim();
    if (settings.store.findInServer) {
        const guildId = ChannelStore.getChannel(channelId)?.guild_id;
        const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
        const emojis: any[] = Array.isArray(guild?.emojis) ? guild.emojis : [];
        const exact = emojis.findLast(e => e?.name === wantedName && e.id);
        if (exact) return { name: String(exact.name), id: String(exact.id) };
    }
    return { name: wantedName, id: fallbackId };
}

function encodeReaction(emoji: { name: string; id: string; }): string {
    return encodeURIComponent(emoji.id ? `${emoji.name}:${emoji.id}` : emoji.name);
}

let active = false;
let removePopover: (() => void) | null = null;

definePlugin({
    name: "Husk",
    description: "Adds Husk button (check settings to change used emoji)",
    tags: ["Emotes", "Fun"],
    authors: [Devs.nin0dev],
    settings,

    start() {
        active = true;
        removePopover = addMessagePopoverButton("husk-react", {
            icon: "icons/EmojiFaceWithCrossedOutEyes.svg",
            tooltip: "Husk",
            label: "Husk",
            async onClick(event) {
                const channelId = event.channelId || "";
                const msg = await getContextMessage(event);
                if (!active) return;
                const msgId = msg?.id;
                if (!channelId || !msgId) return;
                const emoji = resolveHuskEmoji(channelId);
                const encoded = encodeReaction(emoji);
                void RestAPI.put(`/channels/${channelId}/messages/${msgId}/reactions/${encoded}/@me`).catch(() => { });
            },
        });
    },

    stop() {
        active = false;
        removePopover?.();
        removePopover = null;
    },
});
