import { addMessagePopoverButton, updateMessagePopoverButton } from "@api/MessagePopover";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { confirmAction, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const settings = definePluginSettings({
    includePings: {
        type: OptionType.BOOLEAN,
        description: "Will also search for messages that @ the author directly",
        default: false,
        restartNeeded: false,
    },
    includeAuthor: {
        type: OptionType.BOOLEAN,
        description: "Will also search for messages that reply to the author in general, not just that exact message",
        default: false,
        restartNeeded: false,
    },
    hideButtonIfNoReply: {
        type: OptionType.BOOLEAN,
        description: "Hides the button if there are no replies to the message",
        default: true,
        restartNeeded: true,
        onChange(value) {
            updateMessagePopoverButton("find-reply", { hideButtonIfNoReply: value });
        },
    },
});

function compareSnowflakes(a: string, b: string): number {
    if (a.length !== b.length) return a.length - b.length;
    return a < b ? -1 : a > b ? 1 : 0;
}

function findRepliesInList(allInput: Record<string, any>[], targetId: string, target?: Record<string, any>): Record<string, any>[] {
    const all = allInput
        .filter(m => m && !m.deleted && typeof m.id === "string")
        .sort((a, b) => {
            if (typeof a.timestamp === "string" && typeof b.timestamp === "string" && a.timestamp !== b.timestamp) {
                return a.timestamp.localeCompare(b.timestamp);
            }
            return compareSnowflakes(String(a.id), String(b.id));
        });

    const targetAuthor = target?.author?.id;
    const byId = new Map<string, Record<string, any>>();
    for (const m of all) byId.set(m.id, m);

    const found: Record<string, any>[] = [];
    const seen = new Set<string>();

    for (const other of all) {
        if (compareSnowflakes(other.id, targetId) <= 0) continue;

        let matched = other.message_reference?.message_id === targetId;

        if (!matched && settings.store.includePings && targetAuthor) {
            const mentionedInArray = Array.isArray(other.mentions) && other.mentions.some((u: any) => u?.id === targetAuthor);
            const mentionedInContent = typeof other.content === "string" && (
                other.content.includes(`<@${targetAuthor}>`) || other.content.includes(`<@!${targetAuthor}>`)
            );
            if (mentionedInArray || mentionedInContent) matched = true;
        }

        if (!matched && settings.store.includeAuthor && targetAuthor) {
            const refId = other.message_reference?.message_id;
            const ref = other.referenced_message ?? (refId ? byId.get(refId) : undefined);
            if (ref?.author?.id === targetAuthor) matched = true;
        }

        if (matched && !seen.has(other.id)) {
            seen.add(other.id);
            found.push(other);
        }
    }

    return found;
}

function findReplies(channelId: string, targetId: string, target = MessageStore.getMessage(channelId, targetId)): Record<string, any>[] {
    return findRepliesInList(MessageStore.getMessages(channelId, 200), targetId, target);
}

let removePopover: (() => void) | null = null;

definePlugin({
    name: "FindReply",
    description: "Jumps to the earliest reply to a message in a channel (lets you follow past conversations more easily).",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.newwares],
    settings,

    start() {
        removePopover = addMessagePopoverButton("find-reply", {
            icon: "icons/ChatArrowRight.svg",
            tooltip: "Jump to Reply",
            label: "Jump to Reply",
            hideButtonIfNoReply: settings.store.hideButtonIfNoReply,
            async onClick(event) {
                if (!event.channelId || !event.messageId) {
                    showToast?.("FindReply: hover a message first", "info");
                    return;
                }
                const target = await getContextMessage(event);
                let replies = findReplies(event.channelId, event.messageId, target);
                if (!replies.length) {
                    try {
                        const res = await RestAPI.get<Record<string, any>[]>({
                            url: `/channels/${event.channelId}/messages`,
                            query: { after: event.messageId, limit: 100 },
                        });
                        if (Array.isArray(res.body) && res.body.length > 0) {
                            replies = findRepliesInList(res.body, event.messageId, target);
                        }
                    } catch {
                        // Fall through to "Couldn't find a reply."
                    }
                }
                if (!replies.length) {
                    showToast?.("Couldn't find a reply.", "critical");
                    return;
                }
                const guildId = event.guildId || ChannelStore.getChannel(event.channelId)?.guild_id || "@me";
                const urls = replies.map(r => `https://discord.com/channels/${r.guild_id || guildId}/${r.channel_id || event.channelId}/${r.id}`);
                copyToClipboard?.(urls[0]);

                const bodyLines = replies.slice(0, 8).map((reply, idx) => {
                    const author = reply.author?.global_name || reply.author?.username || "User";
                    const snippet = (reply.content || "(attachment)").slice(0, 120);
                    return `${idx + 1}. ${author}: ${snippet}\n   ${urls[idx]}`;
                });

                if (replies.length > 1) {
                    confirmAction({
                        title: `Replies Found (${replies.length})`,
                        body: `${bodyLines.join("\n\n")}\n\nEarliest reply link copied to clipboard.`,
                        confirmText: "Copy All Links",
                        onConfirm() {
                            copyToClipboard?.(urls.join("\n"));
                            showToast?.(`Copied ${urls.length} reply links to clipboard.`, "success");
                        },
                    });
                } else {
                    showAlert(
                        "Earliest Reply",
                        `${bodyLines[0]}\n\nEarliest reply link copied to clipboard.`,
                    );
                }
            },
        });
    },

    stop() {
        removePopover?.();
        removePopover = null;
    },
});
