import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const cleanups: (() => void)[] = [];

function buildMessageUrl(guildId: string | null | undefined, channelId: string, messageId: string): string {
    return `https://discord.com/channels/${guildId || "@me"}/${channelId}/${messageId}`;
}

function openMessage(guildId: string | null | undefined, channelId: string, messageId: string) {
    openExternal?.(buildMessageUrl(guildId, channelId, messageId).replace("https://discord.com", "discord://-"));
}

async function resolveGuildId(channelId: string, hint?: string | null): Promise<string | undefined> {
    const known = ChannelStore.getChannel(channelId)?.guild_id ?? hint ?? undefined;
    if (known) return known;
    try {
        const { body } = await RestAPI.get<{ guild_id?: string | null; }>({ url: `/channels/${channelId}` });
        if (typeof body?.guild_id === "string" && body.guild_id) return body.guild_id;
    } catch {
        // DM or unreachable channel
    }
    return undefined;
}

async function jumpToFirst(event: Equicord.UiClickEvent) {
    const channelId = event.channelId;
    if (!channelId) return;
    const guildId = await resolveGuildId(channelId, event.guildId);
    openMessage(guildId, channelId, "0");
}

async function jumpToLast(event: Equicord.UiClickEvent) {
    const channelId = event.channelId;
    if (!channelId) return;
    try {
        const guildId = await resolveGuildId(channelId, event.guildId);
        const { body } = await RestAPI.get<{ id: string; }[]>({
            url: `/channels/${channelId}/messages`,
            query: { limit: 1 },
        });
        if (Array.isArray(body) && body[0]?.id) openMessage(guildId, channelId, body[0].id);
    } catch { }
}

function channelHasRecipient(channel: Record<string, any> | undefined, userId: string): boolean {
    if (!channel) return false;
    if (Array.isArray(channel.recipient_ids) && channel.recipient_ids.includes(userId)) return true;
    if (Array.isArray(channel.recipients) && channel.recipients.some((r: any) => String(r?.id) === userId)) return true;
    return false;
}

function inDm({ userId, channelId, guildId }: Equicord.ContextMenuContext) {
    return userId && channelId && !guildId ? {} : null;
}

function jumpToDm(event: Equicord.UiClickEvent, jump: (context: Equicord.UiClickEvent) => unknown) {
    let channel = event.channelId ? ChannelStore.getChannel(event.channelId) : undefined;
    if ((!channel || Number(channel.type) !== 1 || (event.userId && !channelHasRecipient(channel, event.userId))) && event.userId) {
        channel = ChannelStore.getChannels().find(ch => Number(ch?.type) === 1 && channelHasRecipient(ch, event.userId!));
    }
    if (!channel || channel.guild_id) return;
    return jump({ ...event, channelId: String(channel.id), guildId: undefined });
}

async function jumpToMessageAuthor(event: Equicord.UiClickEvent, first: boolean) {
    const { channelId, messageId } = event;
    if (!channelId) return;
    const guildId = await resolveGuildId(channelId, event.guildId);
    const msg = messageId ? (MessageStore.getMessage(channelId, messageId) ?? await getContextMessage(event)) : undefined;
    const authorId = msg?.author?.id ?? event.userId;
    if (!authorId || !guildId) return;

    try {
        const { body } = await RestAPI.get<{ messages?: { id: string; author?: { id?: string; }; }[][]; }>({
            url: `/guilds/${guildId}/messages/search`,
            query: { channel_id: channelId, author_id: authorId, sort_by: "timestamp", sort_order: first ? "asc" : "desc" },
        });
        const target = body?.messages?.flat().find(message => message.author?.id === authorId) ?? body?.messages?.[0]?.[0];
        if (target?.id) openMessage(guildId, channelId, target.id);
        else showToast?.("No messages found from this user in this channel.", "critical");
    } catch {
        showToast?.("Failed to search for messages.", "critical");
    }
}

definePlugin({
    name: "JumpTo",
    description: "Adds context menu options to jump to the start or bottom of a channel/DM.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Samwich, Devs.thororen],

    start() {
        for (const navId of ["channel-context", "gdm-context", "thread-context"]) {
            cleanups.push(
                addContextMenuItem(navId, { id: "vc-jump-to-first", label: "Jump To First Message", onClick: jumpToFirst }),
                addContextMenuItem(navId, { id: "vc-jump-to-last", label: "Jump To Last Message", onClick: jumpToLast }),
            );
        }
        cleanups.push(
            addContextMenuItem("user-context", { id: "vc-jump-to-first", label: "Jump To First Message", render: inDm, onClick: event => jumpToDm(event, jumpToFirst) }),
            addContextMenuItem("user-context", { id: "vc-jump-to-last", label: "Jump To Last Message", render: inDm, onClick: event => jumpToDm(event, jumpToLast) }),
            addContextMenuItem("message", { id: "vc-jump-to-first-user", label: "Jump To First Message", requires: "guild", onClick: event => jumpToMessageAuthor(event, true) }),
            addContextMenuItem("message", { id: "vc-jump-to-last-user", label: "Jump To Last Message", requires: "guild", onClick: event => jumpToMessageAuthor(event, false) }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
