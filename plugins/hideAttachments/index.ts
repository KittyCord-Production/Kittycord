import * as DataStore from "@api/DataStore";
import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { addMessagePopoverButton } from "@api/MessagePopover";
import { updateMessage } from "@api/MessageUpdater";
import { ChannelStore, MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage, getRestMessage } from "../viewRaw/messageContext";

const STORE_KEY = "HideMedia_HiddenIds";
const LEGACY_STORE_KEY = "HideAttachments_HiddenIds";
const MEDIA_FIELDS = ["attachments", "embeds", "sticker_items", "components"] as const;

const hiddenIds = new Set<string>();
const snapshots = new Map<string, { channelId: string; media: Record<string, unknown>; }>();
const accessoryRemovers = new Map<string, () => void>();
const pending = new Set<string>();
let active = false;
let save = Promise.resolve();
let removePopover: (() => void) | null = null;

function hasDirectMedia(msg: Record<string, any> | undefined): boolean {
    if (!msg || typeof msg !== "object") return false;
    return MEDIA_FIELDS.some(field => Array.isArray(msg[field]) && msg[field].length > 0);
}

function hasAnyMedia(msg: Record<string, any> | undefined): boolean {
    if (!msg) return false;
    if (hasDirectMedia(msg)) return true;
    const forwarded = msg.message_snapshots;
    return Array.isArray(forwarded) && forwarded.some(s => hasDirectMedia(s?.message));
}

function mediaFields(message: Record<string, any>): Record<string, unknown> {
    const out: Record<string, unknown> = {};
    for (const field of MEDIA_FIELDS) {
        if (field in message) out[field] = message[field];
    }
    if (Array.isArray(message.message_snapshots)) {
        out.message_snapshots = message.message_snapshots;
    }
    return out;
}

function stripMediaFrom(message: Record<string, any>): Record<string, unknown> {
    const out: Record<string, unknown> = {};
    for (const field of MEDIA_FIELDS) {
        if (field in message) out[field] = [];
    }
    if (Array.isArray(message.message_snapshots)) {
        out.message_snapshots = message.message_snapshots.map((snap: any) =>
            snap?.message
                ? {
                    ...snap,
                    message: {
                        ...snap.message,
                        ...Object.fromEntries(MEDIA_FIELDS.filter(f => f in snap.message).map(f => [f, []])),
                    },
                }
                : snap,
        );
    }
    return out;
}

function persist(): Promise<void> {
    const ids = [...hiddenIds];
    save = save.catch(() => {}).then(() => DataStore.set(STORE_KEY, ids));
    return save;
}

function rememberMedia(channelId: string, messageId: string, patch: Record<string, unknown>) {
    const media = { ...snapshots.get(messageId)?.media, ...mediaFields(patch) };
    if (Object.keys(media).length) snapshots.set(messageId, { channelId, media });
}

function attachHiddenAccessory(channelId: string, messageId: string) {
    if (!active || accessoryRemovers.has(messageId)) return;
    accessoryRemovers.set(
        messageId,
        addMessageAccessoryButton(`hide-media-${messageId}`, {
            icon: "icons/EyeSlash.svg",
            label: "Media Hidden",
            text: "Media Hidden",
            tooltip: "Click to show hidden media",
            color: "muted",
            onClick() {
                if (!active) return;
                void toggleMedia(channelId, messageId).then(result => {
                    if (active) showToast?.(result, "info");
                });
            },
        }, messageId),
    );
}

function detachHiddenAccessory(messageId: string) {
    const remove = accessoryRemovers.get(messageId);
    if (remove) {
        remove();
        accessoryRemovers.delete(messageId);
    }
}

async function toggleMedia(channelId: string, messageId: string): Promise<string> {
    if (pending.has(messageId)) return "A media update is already in progress for this message.";
    pending.add(messageId);
    try {
        const message = await getContextMessage({ channelId, messageId });
        if (!active) return "HideMedia is disabled.";
        if (!message) return "Could not find the selected message.";

        if (hiddenIds.has(messageId)) {
            const saved = snapshots.get(messageId);
            const original = saved?.media ?? await getRestMessage(channelId, messageId);
            if (!active) return "HideMedia is disabled.";
            updateMessage(channelId, messageId, {
                ...(original ? mediaFields(original) : {}),
                __equicordHideMedia: false,
            });
            hiddenIds.delete(messageId);
            snapshots.delete(messageId);
            detachHiddenAccessory(messageId);
            await persist();
            return "Showed message media.";
        }

        if (!hasAnyMedia(message)) {
            return "The selected message has no media.";
        }

        rememberMedia(channelId, messageId, message);
        hiddenIds.add(messageId);
        updateMessage(channelId, messageId, {
            ...stripMediaFrom(message),
            __equicordHideMedia: true,
        });
        attachHiddenAccessory(channelId, messageId);
        await persist();
        return "Media Hidden.";
    } finally {
        pending.delete(messageId);
    }
}

function hideIncomingMedia(data: Record<string, any>): Record<string, any> | undefined {
    const { id, channel_id: channelId } = data ?? {};
    if (typeof id !== "string" || typeof channelId !== "string" || !hiddenIds.has(id)) return;
    const stripped = stripMediaFrom(data);
    if (!Object.keys(stripped).length) return;
    rememberMedia(channelId, id, data);
    attachHiddenAccessory(channelId, id);
    return { ...data, ...stripped };
}

function applyHiddenToCachedMessages() {
    if (hiddenIds.size === 0) return;
    const seen = new Set<string>();
    for (const ch of ChannelStore.getChannels()) {
        if (!ch?.id) continue;
        const cid = String(ch.id);
        for (const msg of MessageStore.getMessages(cid, 100)) {
            const mid = typeof msg?.id === "string" ? msg.id : "";
            if (!mid || !hiddenIds.has(mid)) continue;
            seen.add(mid);
            if (hasAnyMedia(msg)) {
                rememberMedia(cid, mid, msg);
                updateMessage(cid, mid, { ...stripMediaFrom(msg), __equicordHideMedia: true });
            } else {
                updateMessage(cid, mid, { __equicordHideMedia: true });
            }
            attachHiddenAccessory(cid, mid);
        }
    }
    for (const mid of hiddenIds) {
        if (!seen.has(mid)) {
            updateMessage("0", mid, { __equicordHideMedia: true });
        }
    }
}

definePlugin({
    name: "HideMedia",
    description: "Hide attachments and embeds for individual messages via hover button",
    tags: ["Chat", "Appearance"],
    authors: [Devs.Ven, Devs.c0nnorgg],
    isVencord: true,

    async start() {
        active = true;
        removePopover = addMessagePopoverButton("hide-media", {
            icon: "icons/EyeSlash.svg",
            tooltip: "Hide / Show Media",
            label: "Hide Media",
            async onClick({ channelId, messageId }) {
                if (!channelId || !messageId) {
                    showToast?.("Select a message first.", "info");
                    return;
                }
                try {
                    showToast?.(await toggleMedia(channelId, messageId), "info");
                } catch {
                    if (active) showToast?.("Could not save the media preference.", "danger");
                }
            },
        });

        const saved = await DataStore.get<string[]>(STORE_KEY) ?? await DataStore.get<string[]>(LEGACY_STORE_KEY);
        if (!active) return;
        if (Array.isArray(saved)) {
            for (const id of saved) {
                if (typeof id === "string") hiddenIds.add(id);
            }
            applyHiddenToCachedMessages();
        }
    },

    stop() {
        active = false;
        removePopover?.();
        removePopover = null;
        for (const remove of accessoryRemovers.values()) remove();
        accessoryRemovers.clear();
        for (const [messageId, { channelId, media }] of snapshots) {
            updateMessage(channelId, messageId, { ...media, __equicordHideMedia: false });
        }
        for (const messageId of hiddenIds) {
            if (!snapshots.has(messageId)) {
                updateMessage("0", messageId, { __equicordHideMedia: false });
            }
        }
        snapshots.clear();
        hiddenIds.clear();
    },

    gatewayBefore: {
        MESSAGE_CREATE: hideIncomingMedia,
        MESSAGE_UPDATE: hideIncomingMedia,
    },
});
