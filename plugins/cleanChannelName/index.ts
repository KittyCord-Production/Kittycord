import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const SMALL_CAPS: Record<string, string> = {
    "ᴀ": "a", "ʙ": "b", "ᴄ": "c", "ᴅ": "d", "ᴇ": "e", "ꜰ": "f", "ɢ": "g", "ʜ": "h", "ɪ": "i", "ᴊ": "j",
    "ᴋ": "k", "ʟ": "l", "ᴍ": "m", "ɴ": "n", "ᴏ": "o", "ᴘ": "p", "ǫ": "q", "ʀ": "r", "ꜱ": "s", "ᴛ": "t",
    "ᴜ": "u", "ᴠ": "v", "ᴡ": "w", "x": "x", "ʏ": "y", "ᴢ": "z",
};

const settings = definePluginSettings({
    ignoredChannels: {
        type: OptionType.STRING,
        description: "Comma separated list of channel IDs to leave untouched.",
        default: "",
    },
});

const cleanups: (() => void)[] = [];

function getIgnored(): Set<string> {
    const out = new Set<string>();
    for (const id of String(settings.store.ignoredChannels ?? "").split(",")) {
        const t = id.trim();
        if (t) out.add(t);
    }
    return out;
}

function toggleIgnoredChannel(channelId: string | undefined): void {
    if (!channelId) {
        showToast?.("Select a channel or thread first.", "warning");
        return;
    }
    const list = Array.from(getIgnored());
    const isIgnored = list.includes(channelId);
    const next = isIgnored ? list.filter(id => id !== channelId) : [...list, channelId];
    settings.store.ignoredChannels = next.join(",");
    showToast?.(
        isIgnored
            ? "Channel will be cleaned by CleanChannelName."
            : "Channel added to CleanChannelName ignore list (Keep Original Name).",
        "success",
    );
}

function computeClean(name: string, type: number): string {
    const separator = type === 2 || type === 4 ? " " : "-";
    const cleaned = name
        .normalize("NFKC")
        .replace(/[ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡxʏᴢ]/g, m => SMALL_CAPS[m] ?? m)
        .replace(/[^ -~]?\p{Extended_Pictographic}[^ -~]?/gu, "")
        .replace(/-?\|-?/g, separator)
        .replace(/-?[^\p{Letter} -~]-?/gu, separator)
        .replace(/-+/g, "-")
        .replace(/(^-|-$)/g, "");
    return cleaned || name;
}

function cleanChannel(ch: any, ignored: Set<string>): boolean {
    if (!ch || typeof ch.id !== "string" || typeof ch.name !== "string" || !ch.name) return false;
    if (ignored.has(ch.id)) return false;
    const cleaned = computeClean(ch.name, Number(ch.type) || 0);
    if (cleaned !== ch.name) {
        ch.name = cleaned;
        return true;
    }
    return false;
}

function cleanChannelList(list: any[] | undefined, ignored: Set<string>): boolean {
    if (!Array.isArray(list)) return false;
    let changed = false;
    for (const ch of list) {
        if (cleanChannel(ch, ignored)) changed = true;
    }
    return changed;
}

definePlugin({
    name: "CleanChannelName",
    description: "Remove emoji and decoration from channel names. Reverts to the original while you're editing the channel.",
    authors: [Devs.AutumnVN],
    tags: ["Appearance", "Customisation", "Chat", "Emotes", "Servers"],
    settings,

    start() {
        cleanups.push(
            addContextMenuItem("channel-context", {
                id: "vc-clean-channel-name-ignore",
                label: "Keep Original Name",
                icon: "icons/Pencil.svg",
                render: ({ channelId }) => ({ checked: Boolean(channelId && getIgnored().has(channelId)) }),
                onClick(event) {
                    toggleIgnoredChannel(event.channelId);
                },
            }),
            addContextMenuItem("thread-context", {
                id: "vc-clean-channel-name-ignore",
                label: "Keep Original Name",
                icon: "icons/Pencil.svg",
                render: ({ channelId }) => ({ checked: Boolean(channelId && getIgnored().has(channelId)) }),
                onClick(event) {
                    toggleIgnoredChannel(event.channelId);
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },

    gatewayBefore: {
        READY(data: any) {
            const ignored = getIgnored();
            let changed = false;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (cleanChannelList(g?.channels, ignored)) changed = true;
                    if (cleanChannelList(g?.threads, ignored)) changed = true;
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(data: any) {
            const ignored = getIgnored();
            const chChanged = cleanChannelList(data?.channels, ignored);
            const thChanged = cleanChannelList(data?.threads, ignored);
            if (chChanged || thChanged) return data;
        },
        CHANNEL_CREATE(data: any) {
            if (cleanChannel(data, getIgnored())) return data;
        },
        CHANNEL_UPDATE(data: any) {
            if (cleanChannel(data, getIgnored())) return data;
        },
        THREAD_CREATE(data: any) {
            if (cleanChannel(data, getIgnored())) return data;
        },
        THREAD_UPDATE(data: any) {
            if (cleanChannel(data, getIgnored())) return data;
        },
        THREAD_LIST_SYNC(data: any) {
            if (cleanChannelList(data?.threads, getIgnored())) return data;
        },
    },
});
