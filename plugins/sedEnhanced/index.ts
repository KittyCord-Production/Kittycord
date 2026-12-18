import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const sedRegex =
    /^s(?<sep>[/|$#@!])(?<match>(?!\1)(?:(?![^\\]\1).)*.|)\1(?<replace>(?!\1)(?:(?![^\\]\1).)*.|)\1?(?<modes>[rgmisudyv]*)$/;

const settings = definePluginSettings({
    regexByDefault: {
        description: "Inverts the `r` flag, so using the `r` flag enables non-regex mode, and omitting it uses regex mode.",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

interface LastOwnMessage {
    id: string;
    content: string;
    hasAttachments: boolean;
}

let selfId: string | null = null;
const lastOwnByChannel = new Map<string, LastOwnMessage>();

function getSelfId(): string | null {
    if (selfId) return selfId;
    const me = UserStore.getCurrentUser();
    if (typeof me?.id === "string") {
        selfId = me.id;
        return selfId;
    }
    return null;
}

function isEditableMessageType(type: unknown): boolean {
    return type === undefined || type === 0 || type === 19;
}

function getLastOwnMessage(channelId: string): LastOwnMessage | undefined {
    const cached = lastOwnByChannel.get(channelId);
    if (cached) return cached;

    const meId = getSelfId();
    if (!meId) return undefined;

    const recent = MessageStore.getMessages(channelId, 50);
    for (let i = recent.length - 1; i >= 0; i--) {
        const msg = recent[i];
        if (msg?.author?.id === meId && typeof msg.id === "string" && isEditableMessageType(msg.type)) {
            const entry: LastOwnMessage = {
                id: msg.id,
                content: typeof msg.content === "string" ? msg.content : "",
                hasAttachments: Array.isArray(msg.attachments) && msg.attachments.length > 0,
            };
            lastOwnByChannel.set(channelId, entry);
            return entry;
        }
    }
    return undefined;
}

definePlugin({
    name: "SedEnhanced",
    description: "Expands on Discord's rudimentary `sed` support.",
    authors: [EquicordDevs.dawn, EquicordDevs.Willow, EquicordDevs.kat],
    tags: ["Chat"],
    settings,

    start() {
        lastOwnByChannel.clear();
        getSelfId();
    },

    stop() {
        lastOwnByChannel.clear();
        selfId = null;
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const meId = getSelfId();
            if (!meId || msg?.author?.id !== meId || !isEditableMessageType(msg.type)) return;
            if (typeof msg.channel_id !== "string" || typeof msg.id !== "string") return;
            lastOwnByChannel.set(msg.channel_id, {
                id: msg.id,
                content: typeof msg.content === "string" ? msg.content : "",
                hasAttachments: Array.isArray(msg.attachments) && msg.attachments.length > 0,
            });
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (typeof msg?.channel_id !== "string" || typeof msg?.id !== "string") return;
            const prev = lastOwnByChannel.get(msg.channel_id);
            if (!prev || prev.id !== msg.id) return;
            if (typeof msg.content === "string") prev.content = msg.content;
            if (Array.isArray(msg.attachments)) prev.hasAttachments = msg.attachments.length > 0;
        },
        MESSAGE_DELETE(data: { channel_id?: string; id?: string; }) {
            if (typeof data?.channel_id !== "string" || typeof data?.id !== "string") return;
            if (lastOwnByChannel.get(data.channel_id)?.id === data.id) {
                lastOwnByChannel.delete(data.channel_id);
            }
        },
        MESSAGE_DELETE_BULK(data: { channel_id?: string; ids?: string[]; }) {
            if (typeof data?.channel_id !== "string" || !Array.isArray(data?.ids)) return;
            const cached = lastOwnByChannel.get(data.channel_id);
            if (cached && data.ids.includes(cached.id)) {
                lastOwnByChannel.delete(data.channel_id);
            }
        },
    },

    onBeforeMessageSend(channelId, message) {
        if (!message.content) return;
        const matchObj = message.content.match(sedRegex);
        const groups = matchObj?.groups;
        if (!groups || groups.match == null || groups.replace == null || groups.modes == null) return;

        const toEdit = getLastOwnMessage(channelId);
        if (!toEdit) return { cancel: true };

        let pattern = groups.match;
        let replace = groups.replace;
        const flags = groups.modes.split("");
        const isRegex = flags.includes("r") !== settings.store.regexByDefault;

        if (!isRegex) {
            const escapeChars = /\\([*?+/])/g;
            pattern = pattern.replace(escapeChars, (_m, x: string) => x);
            replace = replace.replace(escapeChars, (_m, x: string) => x);
        }

        let find: string | RegExp = pattern;
        if (isRegex) {
            try {
                const regexFlags = flags.filter(f => "gmisudyv".includes(f)).join("");
                find = new RegExp(pattern, regexFlags);
            } catch {
                return { cancel: true };
            }
        }

        const replaced = flags.includes("g")
            ? typeof find === "string"
                ? toEdit.content.replaceAll(find, replace)
                : toEdit.content.replaceAll(find.global ? find : new RegExp(find.source, `${find.flags}g`), replace)
            : toEdit.content.replace(find, replace);

        if (!replaced.trim() && !toEdit.hasAttachments) {
            RestAPI.del({ url: `/channels/${channelId}/messages/${toEdit.id}` })
                .then(() => {
                    if (lastOwnByChannel.get(channelId)?.id === toEdit.id) {
                        lastOwnByChannel.delete(channelId);
                    }
                })
                .catch(() => {
                    showToast?.("SedEnhanced: failed to delete message.", "danger");
                });
        } else if (replaced !== toEdit.content) {
            RestAPI.patch({ url: `/channels/${channelId}/messages/${toEdit.id}`, body: { content: replaced } })
                .then(() => {
                    toEdit.content = replaced;
                })
                .catch(() => {
                    showToast?.("SedEnhanced: failed to edit message.", "danger");
                });
        }

        return { cancel: true };
    },
});
