import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { SITE_URL } from "@utils/branding";
import { GuildStore, MessageStore, SelectedChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BLOCKED_GIF_URL = `${SITE_URL}/assets/plugins/stickerBlocker/blocked.gif`;
const MAX_ACCESSORIES = 50;

const settings = definePluginSettings({
    showGif: {
        type: OptionType.BOOLEAN,
        description: "Whether to show a snazzy cat gif",
        default: true,
        restartNeeded: true,
    },
    showMessage: {
        type: OptionType.BOOLEAN,
        description: "Whether to show a message detailing which id was blocked",
        default: false,
        restartNeeded: true,
    },
    showButton: {
        type: OptionType.BOOLEAN,
        description: "Whether to show a button to unblock the gif",
        default: true,
        restartNeeded: true,
    },
    blockedStickers: {
        type: OptionType.STRING,
        description: "The list of blocked sticker IDs (don't edit unless you know what you're doing)",
        default: "",
    },
});

const MAX_REMOVED_TRACKED = 200;

const accessoryDisposers = new Map<string, () => void>();
const removedByMessage = new Map<string, { channelId: string; stickers: { id: string; name?: string; format_type?: number }[] }>();

function parseBlockedIds(): Set<string> {
    const out = new Set<string>();
    for (const part of (settings.store.blockedStickers || "").split(",")) {
        const id = part.trim();
        if (id) out.add(id);
    }
    return out;
}

function toggleBlock(id: string): boolean {
    const ids = parseBlockedIds();
    const wasBlocked = ids.has(id);
    if (wasBlocked) ids.delete(id);
    else ids.add(id);
    settings.store.blockedStickers = [...ids].join(", ");
    return !wasBlocked;
}

function unblock(id: string) {
    if (parseBlockedIds().has(id)) toggleBlock(id);
    for (const [messageId, entry] of removedByMessage) {
        const restored = entry.stickers.filter(s => s.id === id);
        if (!restored.length) continue;
        entry.stickers = entry.stickers.filter(s => s.id !== id);
        const current: Record<string, any>[] = MessageStore.getMessage(entry.channelId, messageId)?.sticker_items ?? [];
        updateMessage(entry.channelId, messageId, { sticker_items: [...current.filter(s => s?.id !== id), ...restored] });
        accessoryDisposers.get(messageId)?.();
        accessoryDisposers.delete(messageId);
        if (entry.stickers.length) attachUnblockButtons(messageId, entry.stickers);
        else removedByMessage.delete(messageId);
    }
}

function scrubChannel(channelId: string) {
    for (const msg of MessageStore.getMessages(channelId, 100)) {
        if (typeof msg?.id === "string" && scrubStickers(msg, channelId)) {
            updateMessage(channelId, msg.id, { sticker_items: msg.sticker_items, stickers: msg.stickers });
        }
    }
}

function attachUnblockButtons(messageId: string, removed: { id: string; name?: string }[]) {
    if ((!settings.store.showGif && !settings.store.showButton && !settings.store.showMessage) || !messageId || !removed.length) return;
    const prev = accessoryDisposers.get(messageId);
    if (prev) {
        prev();
        accessoryDisposers.delete(messageId);
    }
    while (accessoryDisposers.size >= MAX_ACCESSORIES) {
        const oldest = accessoryDisposers.keys().next().value;
        if (!oldest) break;
        accessoryDisposers.get(oldest)?.();
        accessoryDisposers.delete(oldest);
    }

    const children: Equicord.UiNode[] = removed.flatMap((s): Equicord.UiNode[] => [
        ...(settings.store.showGif ? [{ type: "image" as const, src: BLOCKED_GIF_URL, size: 160, radius: 20 }] : []),
        ...(settings.store.showMessage ? [{ type: "text" as const, text: `Blocked Sticker. ID: ${s.id}, NAME: ${s.name ?? "Unknown"}` }] : []),
        ...(settings.store.showButton ? [{
            type: "button" as const,
            id: `unblock-${s.id}`,
            label: settings.store.showMessage ? "Unblock" : `Unblock ${s.name ?? s.id}`,
            icon: "icons/StickerPlus.svg",
            variant: "danger" as const,
            size: "small" as const,
            action: `unblock:${s.id}`,
        }] : []),
    ]);

    const dispose = addMessageAccessoryButton(`sticker-blocker-${messageId}`, {
        icon: "icons/StickerMinus.svg",
        label: "Blocked Sticker",
        tooltip: "Unblock sticker",
        node: {
            type: "row",
            gap: 6,
            wrap: true,
            children,
        },
        onClick(ev) {
            if (ev.action?.startsWith("unblock:")) unblock(ev.action.slice("unblock:".length));
        },
    }, messageId);
    accessoryDisposers.set(messageId, dispose);
}

function scrubStickers(msg: Record<string, any>, channelId: string = msg?.channel_id): boolean {
    if (!msg || typeof msg !== "object") return false;
    const blocked = parseBlockedIds();
    if (blocked.size === 0) return false;

    const removed: { id: string; name?: string; format_type?: number }[] = [];
    const seenRemoved = new Set<string>();
    let changed = false;

    if (Array.isArray(msg.sticker_items) && msg.sticker_items.length > 0) {
        const kept = [];
        for (const s of msg.sticker_items) {
            if (s && typeof s.id === "string" && blocked.has(s.id)) {
                if (!seenRemoved.has(s.id)) {
                    seenRemoved.add(s.id);
                    removed.push(s);
                }
                changed = true;
            } else {
                kept.push(s);
            }
        }
        if (changed) msg.sticker_items = kept;
    }

    if (Array.isArray(msg.stickers) && msg.stickers.length > 0) {
        const kept = [];
        let stickersChanged = false;
        for (const s of msg.stickers) {
            if (s && typeof s.id === "string" && blocked.has(s.id)) {
                if (!seenRemoved.has(s.id)) {
                    seenRemoved.add(s.id);
                    removed.push(s);
                }
                stickersChanged = true;
                changed = true;
            } else {
                kept.push(s);
            }
        }
        if (stickersChanged) msg.stickers = kept;
    }

    if (changed && removed.length > 0) {
        if (typeof msg.id === "string") {
            while (removedByMessage.size >= MAX_REMOVED_TRACKED) {
                const oldest = removedByMessage.keys().next().value;
                if (!oldest) break;
                removedByMessage.delete(oldest);
            }
            removedByMessage.set(msg.id, { channelId: String(channelId), stickers: removed });
            attachUnblockButtons(msg.id, removed);
        }
    }

    return changed;
}

function stickerMenuItem(id: string, channelId?: string | null) {
    return {
        id: "add-sticker-block",
        label: parseBlockedIds().has(id) ? "Unblock Sticker" : "Block Sticker",
        onClick() {
            if (parseBlockedIds().has(id)) unblock(id);
            else {
                toggleBlock(id);
                if (channelId) scrubChannel(channelId);
            }
        },
    };
}

const messageContextMenuPatch: NavContextMenuPatchCallback = (children, { channelId, messageId }) => {
    if (!channelId || !messageId) return;
    const msg = MessageStore.getMessage(channelId, messageId);
    const items: any[] = Array.isArray(msg?.sticker_items) ? msg.sticker_items : [];
    const target = items.find(s => s?.id && s.format_type !== 3) ?? removedByMessage.get(messageId)?.stickers.find(s => s.format_type !== 3);
    if (!target) return;
    findGroupChildrenByChildId("copy-link", children)?.push(stickerMenuItem(String(target.id), channelId));
};

definePlugin({
    name: "StickerBlocker",
    description: "Allows you to block stickers from being displayed.",
    authors: [Devs.Samwich],
    tags: ["Chat", "Emotes", "Utility"],
    settings,

    contextMenus: {
        "message": messageContextMenuPatch,
        "expression-picker"(children, { stickerId }) {
            if (!stickerId) return;
            for (const guild of GuildStore.getGuilds()) {
                const sticker = guild.stickers?.find((item: any) => item.id === stickerId);
                if (!sticker) continue;
                if (sticker.format_type !== 3) children.push(stickerMenuItem(stickerId, SelectedChannelStore.getChannelId()));
                return;
            }
        },
    },

    stop() {
        for (const dispose of accessoryDisposers.values()) dispose();
        accessoryDisposers.clear();
        for (const [messageId, { channelId, stickers }] of removedByMessage) {
            updateMessage(channelId, messageId, { sticker_items: [...(MessageStore.getMessage(channelId, messageId)?.sticker_items ?? []), ...stickers] });
        }
        removedByMessage.clear();
    },

    gateway: {
        "equicord:messages-loaded"({ channelId }: { channelId: string; }) {
            scrubChannel(channelId);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (scrubStickers(data)) return data;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (scrubStickers(data)) return data;
        },
    },
});
