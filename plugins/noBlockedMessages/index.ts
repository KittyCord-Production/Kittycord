import { definePluginSettings } from "@api/Settings";
import { MessageStore, RelationshipStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    alsoHideIgnoredUsers: {
        type: OptionType.BOOLEAN,
        description: "Also hide messages from ignored users.",
        default: true,
        restartNeeded: false,
    },
    disableNotifications: {
        type: OptionType.BOOLEAN,
        description: "Hide new message notifications for blocked users. Always true if \"Default Hide Users\" is enabled below and the user triggering the notification is not exempted in \"Override Users\".",
        default: false,
        restartNeeded: false,
    },
    allowAutoModMessages: {
        type: OptionType.BOOLEAN,
        description: "Allow messages sent by AutoMod to bypass filtering.",
        default: true,
        restartNeeded: false,
    },
    hideBlockedUserReplies: {
        type: OptionType.BOOLEAN,
        description: "Hide replies to blocked users.",
        default: false,
        restartNeeded: false,
    },
    defaultHideUsers: {
        type: OptionType.BOOLEAN,
        description: "If enabled, messages from blocked users will be completely hidden and any messages from user IDs in the override list will be collapsed (default Discord behavior) instead. If disabled, messages from blocked users will be collapsed and any messages from user IDs in the override list will be completely hidden instead.",
        default: true,
        restartNeeded: false,
    },
    overrideUsers: {
        type: OptionType.STRING,
        description: "Comma separated list of user IDs which will be hidden or collapsed instead of the default behavior selected above.",
        restartNeeded: false,
        default: "",
    },
});

const blockedUsers = new Set<string>();
const ignoredUsers = new Set<string>();
const messageAuthors = new Map<string, string>();
const MAX_CACHED_MESSAGES = 1000;

interface RelationshipEntry {
    id?: string;
    type?: number;
    user_ignored?: boolean;
    user?: { id?: string };
}

function recordRelationship(rel: RelationshipEntry): void {
    const id = rel.id ?? rel.user?.id;
    if (typeof id !== "string" || !id) return;
    if (rel.type === 2) blockedUsers.add(id);
    else blockedUsers.delete(id);
    if (rel.user_ignored) ignoredUsers.add(id);
    else ignoredUsers.delete(id);
}

function cacheMessageAuthor(id: unknown, authorId: unknown): void {
    if (typeof id !== "string" || typeof authorId !== "string") return;
    if (messageAuthors.size >= MAX_CACHED_MESSAGES) {
        const first = messageAuthors.keys().next().value;
        if (first !== undefined) messageAuthors.delete(first);
    }
    messageAuthors.set(id, authorId);
}

function parseOverrideUsers(): Set<string> {
    const set = new Set<string>();
    for (const part of settings.store.overrideUsers.split(",")) {
        const id = part.trim();
        if (id) set.add(id);
    }
    return set;
}

function keepSuppressedMessage(userId: string): boolean {
    const overrides = parseOverrideUsers();
    return settings.store.defaultHideUsers ? overrides.has(userId) : !overrides.has(userId);
}

function isUserSuppressed(userId: string | undefined): boolean {
    if (!userId) return false;
    if (blockedUsers.has(userId)) return true;
    if (settings.store.alsoHideIgnoredUsers && ignoredUsers.has(userId)) return true;
    const rel = RelationshipStore.getRelationship(userId);
    if (rel) {
        if (rel.type === 2) return true;
        if (settings.store.alsoHideIgnoredUsers && Boolean(rel.user_ignored)) return true;
    }
    return false;
}

function resolveAuthorId(msg: Record<string, any>): string | undefined {
    if (typeof msg.author?.id === "string") return msg.author.id;
    if (typeof msg.id === "string") {
        const cached = messageAuthors.get(msg.id);
        if (cached) return cached;
        if (typeof msg.channel_id === "string") {
            const stored = MessageStore.getMessage(msg.channel_id, msg.id);
            if (typeof stored?.author?.id === "string") return stored.author.id;
        }
    }
    return undefined;
}

function resolveReferenceAuthorId(msg: Record<string, any>): string | undefined {
    if (typeof msg.referenced_message?.author?.id === "string") {
        return msg.referenced_message.author.id;
    }
    const ref = msg.message_reference;
    if (typeof ref?.message_id === "string") {
        const cached = messageAuthors.get(ref.message_id);
        if (cached) return cached;
        const refChan = typeof ref.channel_id === "string" ? ref.channel_id : msg.channel_id;
        if (typeof refChan === "string") {
            const stored = MessageStore.getMessage(refChan, ref.message_id);
            if (typeof stored?.author?.id === "string") return stored.author.id;
        }
    }
    return undefined;
}

function evaluateMessage(msg: Record<string, any>): { suppressed: boolean; hide: boolean } {
    const authorId = resolveAuthorId(msg);
    const interactionUserId: string | undefined = msg.interaction?.user?.id ?? msg.interaction_metadata?.user?.id;

    let prefixCmdAuthorId: string | undefined;
    if (msg.author?.bot && msg.message_reference?.message_id) {
        prefixCmdAuthorId = resolveReferenceAuthorId(msg);
    }

    const suppressed =
        isUserSuppressed(authorId) ||
        isUserSuppressed(interactionUserId) ||
        isUserSuppressed(prefixCmdAuthorId);

    const hide =
        (isUserSuppressed(authorId) && !keepSuppressedMessage(authorId!)) ||
        (isUserSuppressed(interactionUserId) && !keepSuppressedMessage(interactionUserId!)) ||
        (isUserSuppressed(prefixCmdAuthorId) && !keepSuppressedMessage(prefixCmdAuthorId!));

    return { suppressed, hide };
}

function shouldHideMessage(msg: Record<string, any>, isNewMessage: boolean): boolean {
    if (!msg) return false;
    if (msg.type === 24 && settings.store.allowAutoModMessages) return false;

    // Thread starter message (type 21): attribute to the actual referenced starter message if available
    if (msg.type === 21) {
        const starter = msg.referenced_message
            ?? (msg.message_reference?.message_id
                ? MessageStore.getMessage(
                    String(msg.message_reference.channel_id ?? msg.channel_id ?? ""),
                    String(msg.message_reference.message_id),
                )
                : undefined);
        if (starter && typeof starter === "object") {
            const starterEval = evaluateMessage(starter);
            return starterEval.suppressed && (starterEval.hide || (isNewMessage && settings.store.disableNotifications));
        }
    }

    const own = evaluateMessage(msg);
    if (own.suppressed) {
        return own.hide || (isNewMessage && settings.store.disableNotifications);
    }

    if (settings.store.hideBlockedUserReplies) {
        const refMsg = msg.referenced_message;
        if (refMsg && typeof refMsg === "object") {
            const refEval = evaluateMessage(refMsg);
            if (refEval.suppressed) {
                return refEval.hide || (isNewMessage && settings.store.disableNotifications);
            }
        } else if (msg.message_reference?.message_id) {
            const refAuthorId = resolveReferenceAuthorId(msg);
            if (isUserSuppressed(refAuthorId)) {
                return !keepSuppressedMessage(refAuthorId!) || (isNewMessage && settings.store.disableNotifications);
            }
        }
    }

    return false;
}

definePlugin({
    name: "NoBlockedMessages",
    description: "Hide all blocked/ignored messages from chat completely.",
    authors: [Devs.rushii, Devs.Samu, Devs.jamesbt365, Devs.Elvyra, EquicordDevs.Etorix],
    isVencord: true,
    isModified: true,
    tags: ["Accessibility", "Chat"],
    settings,

    start() {
        blockedUsers.clear();
        ignoredUsers.clear();
        messageAuthors.clear();
        for (const rel of RelationshipStore.getBlocked()) {
            recordRelationship(rel);
        }
    },

    stop() {
        blockedUsers.clear();
        ignoredUsers.clear();
        messageAuthors.clear();
    },

    gateway: {
        READY(data: { relationships?: RelationshipEntry[] }) {
            blockedUsers.clear();
            ignoredUsers.clear();
            if (Array.isArray(data?.relationships)) {
                for (const rel of data.relationships) recordRelationship(rel);
            }
        },
        RELATIONSHIP_ADD(data: RelationshipEntry) {
            if (data) recordRelationship(data);
        },
        RELATIONSHIP_UPDATE(data: RelationshipEntry) {
            if (data) recordRelationship(data);
        },
        RELATIONSHIP_REMOVE(data: RelationshipEntry) {
            const id = data?.id ?? data?.user?.id;
            if (typeof id === "string") {
                blockedUsers.delete(id);
                ignoredUsers.delete(id);
            }
        },
        MESSAGE_DELETE(data: { id?: string }) {
            if (typeof data?.id === "string") messageAuthors.delete(data.id);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (!data) return;
            cacheMessageAuthor(data.id, data.author?.id);
            if (shouldHideMessage(data, true)) return false;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (!data) return;
            if (data.author?.id) cacheMessageAuthor(data.id, data.author.id);
            if (shouldHideMessage(data, false)) return false;
        },
    },
});
