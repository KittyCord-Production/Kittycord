import { addContextMenuItem } from "@api/ContextMenu";
import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { SITE_URL } from "@utils/branding";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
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

const disposers: (() => void)[] = [];
const accessoryDisposers = new Map<string, () => void>();
const removedByMessage = new Map<string, { id: string; name?: string }[]>();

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

function attachUnblockButtons(messageId: string, removed: { id: string; name?: string }[]) {
    if (!settings.store.showButton || !messageId || !removed.length) return;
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

    const buttons: Equicord.UiNode[] = removed.map(s => ({
        type: "button",
        id: `unblock-${s.id}`,
        label: settings.store.showMessage ? "Unblock" : `Unblock ${s.name ?? s.id}`,
        icon: "icons/StickerPlus.svg",
        variant: "danger",
        size: "small",
        action: `unblock:${s.id}`,
    }));

    const dispose = addMessageAccessoryButton(`sticker-blocker-${messageId}`, {
        icon: "icons/StickerMinus.svg",
        label: "Blocked Sticker",
        tooltip: "Unblock sticker",
        node: {
            type: "row",
            gap: 6,
            wrap: true,
            children: buttons,
        },
        onClick(ev) {
            const id = ev.action?.startsWith("unblock:") ? ev.action.slice("unblock:".length) : removed[0]?.id;
            if (!id) return;
            toggleBlock(id);
            showToast?.(`Unblocked sticker ${id}.`, "success");
            dispose();
            accessoryDisposers.delete(messageId);
        },
    }, messageId);
    accessoryDisposers.set(messageId, dispose);
}

function scrubStickers(msg: Record<string, any>): boolean {
    if (!msg || typeof msg !== "object") return false;
    const blocked = parseBlockedIds();
    if (blocked.size === 0) return false;

    const removed: { id: string; name?: string }[] = [];
    const seenRemoved = new Set<string>();
    let changed = false;

    if (Array.isArray(msg.sticker_items) && msg.sticker_items.length > 0) {
        const kept = [];
        for (const s of msg.sticker_items) {
            if (s && typeof s.id === "string" && blocked.has(s.id)) {
                if (!seenRemoved.has(s.id)) {
                    seenRemoved.add(s.id);
                    removed.push({ id: s.id, name: s.name });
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
                    removed.push({ id: s.id, name: s.name });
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
            removedByMessage.set(msg.id, removed);
        }
        if (settings.store.showMessage) {
            const notices = removed.map(s => `Blocked Sticker. ID: ${s.id}, NAME: ${s.name ?? "Unknown"}`);
            const prefix = typeof msg.content === "string" && msg.content.length > 0 ? `${msg.content}\n` : "";
            msg.content = `${prefix}${notices.join("\n")}`;
        }
        if (settings.store.showGif) {
            if (!Array.isArray(msg.embeds)) msg.embeds = [];
            msg.embeds.push({
                type: "image",
                url: BLOCKED_GIF_URL,
                image: { url: BLOCKED_GIF_URL, width: 160, height: 160 },
            });
        }
        if (typeof msg.id === "string") {
            attachUnblockButtons(msg.id, removed);
        }
    }

    return changed;
}

definePlugin({
    name: "StickerBlocker",
    description: "Allows you to block stickers from being displayed.",
    authors: [Devs.Samwich],
    tags: ["Chat", "Emotes", "Utility"],
    settings,

    start() {
        disposers.push(
            addContextMenuItem("message", {
                id: "add-sticker-block",
                icon: "icons/StickerMinus.svg",
                label: "Block / Unblock Sticker",
                onClick(ev) {
                    if (!ev.channelId || !ev.messageId) return;
                    const msg = MessageStore.getMessage(ev.channelId, ev.messageId);
                    const items: any[] = Array.isArray(msg?.sticker_items) ? msg.sticker_items : [];
                    const target = items.find(s => s?.id && s.format_type !== 3)
                        ?? removedByMessage.get(ev.messageId)?.[0];
                    if (!target) {
                        showToast?.("No blockable sticker on this message.", "info");
                        return;
                    }
                    const nowBlocked = toggleBlock(String(target.id));
                    showToast?.(
                        `${nowBlocked ? "Blocked" : "Unblocked"} sticker ${target.name ?? target.id}.`,
                        nowBlocked ? "warning" : "success",
                    );
                },
            }),
            addContextMenuItem("expression-picker", {
                id: "add-sticker-block",
                icon: "icons/StickerMinus.svg",
                label: "Block / Unblock Sticker",
                onClick(ev) {
                    const id = typeof ev.value === "string" ? ev.value.trim() : "";
                    if (!/^\d+$/.test(id)) {
                        showToast?.(
                            "StickerBlocker: no sticker ID supplied. Right-click a message with a sticker or edit Blocked Stickers in settings.",
                            "info",
                        );
                        return;
                    }
                    const nowBlocked = toggleBlock(id);
                    showToast?.(
                        `${nowBlocked ? "Blocked" : "Unblocked"} sticker ${id}.`,
                        nowBlocked ? "warning" : "success",
                    );
                },
            }),
        );
    },

    stop() {
        while (disposers.length) disposers.pop()?.();
        for (const dispose of accessoryDisposers.values()) dispose();
        accessoryDisposers.clear();
        removedByMessage.clear();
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
