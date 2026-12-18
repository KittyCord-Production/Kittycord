import { showNotification } from "@api/Notifications";
import { ChannelStore, GuildStore, PresenceStore, RelationshipStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const CHANNEL_DM = 1;
const CHANNEL_GROUP_DM = 3;
const THREAD_TYPES = new Set([10, 11, 12]);
const MESSAGE_TYPE_REPLY = 19;
const SUPPRESS_NOTIFICATIONS_FLAG = 4096;

function getDisplayName(
    guildId: string | undefined,
    user: Record<string, any> | undefined,
    member?: Record<string, any>,
): string {
    if (typeof member?.nick === "string" && member.nick) return member.nick;
    const uid = typeof user?.id === "string" ? user.id : undefined;
    if (guildId && uid) {
        const guild = GuildStore.getGuild(guildId);
        if (Array.isArray(guild?.members)) {
            const gm = guild.members.find((m: any) => (m?.user?.id ?? m?.user_id) === uid);
            if (typeof gm?.nick === "string" && gm.nick) return gm.nick;
        }
    }
    if (uid) {
        const rel = RelationshipStore.getRelationship(uid);
        if (typeof rel?.nickname === "string" && rel.nickname) return rel.nickname;
    }
    const cached = uid ? UserStore.getUser(uid) : undefined;
    return (
        user?.global_name
        || user?.globalName
        || cached?.global_name
        || cached?.globalName
        || user?.username
        || cached?.username
        || "Unknown"
    );
}

function formatChannelName(channel: Record<string, any> | undefined, withPrefix = false): string {
    if (!channel) return "";
    if (channel.type === CHANNEL_GROUP_DM) {
        if (typeof channel.name === "string" && channel.name) return channel.name;
        const meId = UserStore.getCurrentUser()?.id;
        if (Array.isArray(channel.recipients) && channel.recipients.length > 0) {
            const names = channel.recipients
                .filter((r: any) => r && r.id !== meId)
                .map((r: any) => getDisplayName(undefined, r));
            if (names.length > 0) return names.join(", ");
        }
        if (Array.isArray(channel.recipient_ids) && channel.recipient_ids.length > 0) {
            const names = channel.recipient_ids
                .filter((id: any) => typeof id === "string" && id !== meId)
                .map((id: string) => getDisplayName(undefined, UserStore.getUser(id) ?? { id }));
            if (names.length > 0) return names.join(", ");
        }
        return "Group DM";
    }
    const name = typeof channel.name === "string" ? channel.name : "";
    if (!name) return "";
    if (THREAD_TYPES.has(channel.type)) {
        return `"${name}"`;
    }
    // Prefix text/announcement/forum/media channels with `#` when requested.
    const isVoice = channel.type === 2 || channel.type === 13;
    return withPrefix && !isVoice ? `#${name}` : name;
}

function makeTitle(channel: Record<string, any> | undefined, message: Record<string, any>): string {
    const guildId = typeof channel?.guild_id === "string"
        ? channel.guild_id
        : (typeof message.guild_id === "string" ? message.guild_id : undefined);
    const username = getDisplayName(guildId, message.author, message.member);

    let title = username;
    if (message.type === MESSAGE_TYPE_REPLY && message.referenced_message?.author) {
        const refAuthor = message.referenced_message.author;
        const replyUsername = getDisplayName(guildId, refAuthor, message.referenced_message.member);
        title = `${username} replying to ${replyUsername}`;
    }

    if (channel?.type !== CHANNEL_DM && (channel || guildId)) {
        const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
        const parent = typeof channel?.parent_id === "string" ? ChannelStore.getChannel(channel.parent_id) : undefined;

        let where = "";
        if (channel) {
            if (THREAD_TYPES.has(channel.type)) {
                const threadLabel = formatChannelName(channel, false);
                const parentLabel = formatChannelName(parent, true);
                where = parentLabel ? `${threadLabel} in ${parentLabel}` : threadLabel;
            } else {
                where = formatChannelName(channel, true);
            }
        }

        if (guild?.name) {
            where = where ? `${where}, ${guild.name}` : String(guild.name);
        }
        if (where) {
            title += `\n(${where})`;
        }
    }

    return title;
}

function formatBody(message: Record<string, any>): string {
    if (typeof message.content === "string" && message.content.trim()) {
        return message.content;
    }
    if (Array.isArray(message.attachments) && message.attachments.length > 0) {
        const count = message.attachments.length;
        return `[${count} attachment${count === 1 ? "" : "s"}]`;
    }
    if (Array.isArray(message.sticker_items) && message.sticker_items.length > 0) {
        return `[Sticker: ${message.sticker_items[0]?.name ?? "sticker"}]`;
    }
    if (Array.isArray(message.embeds) && message.embeds.length > 0) {
        return message.embeds[0]?.title ? `[Embed: ${message.embeds[0].title}]` : "[Embed]";
    }
    return "";
}

function hasMentionedRole(guildId: string | undefined, mentionRoles: unknown, meId: string): boolean {
    if (!guildId || !Array.isArray(mentionRoles) || mentionRoles.length === 0) return false;
    const guild = GuildStore.getGuild(guildId);
    if (!Array.isArray(guild?.members)) return false;
    const selfMember = guild.members.find((m: any) => (m?.user?.id ?? m?.user_id) === meId);
    if (!Array.isArray(selfMember?.roles) || selfMember.roles.length === 0) return false;
    const myRoles = new Set(selfMember.roles.map(String));
    return mentionRoles.some(r => myRoles.has(String(r)));
}

function shouldNotify(channel: Record<string, any> | undefined, message: Record<string, any>, meId: string): boolean {
    if (!message?.author?.id || message.author.id === meId) return false;
    if (((message.flags ?? 0) & SUPPRESS_NOTIFICATIONS_FLAG) !== 0) return false;
    if (RelationshipStore.getRelationship(message.author.id)?.type === 2) return false;
    if (PresenceStore.getStatus()?.status === "dnd") return false;

    const guildId = typeof channel?.guild_id === "string"
        ? channel.guild_id
        : (typeof message.guild_id === "string" ? message.guild_id : undefined);

    if (channel?.type === CHANNEL_DM || channel?.type === CHANNEL_GROUP_DM || (!channel && !guildId)) return true;
    if (message.mention_everyone === true) return true;
    if (Array.isArray(message.mentions) && message.mentions.some((m: any) => m?.id === meId)) return true;
    if (hasMentionedRole(guildId, message.mention_roles, meId)) return true;
    return false;
}

definePlugin({
    name: "NotificationTitle",
    description: "Makes desktop notifications more informative",
    tags: ["Appearance", "Notifications"],
    authors: [Devs.Kyuuhachi],

    gateway: {
        MESSAGE_CREATE(message: Record<string, any>) {
            const meId = UserStore.getCurrentUser()?.id;
            if (typeof meId !== "string" || !meId) return;
            const channel = typeof message?.channel_id === "string" ? ChannelStore.getChannel(message.channel_id) : undefined;
            if (!shouldNotify(channel, message, meId)) return;

            const title = makeTitle(channel, message);
            const body = formatBody(message);
            const author = message.author;
            const icon = typeof author?.id === "string" && typeof author?.avatar === "string" && author.avatar
                ? `https://cdn.discordapp.com/avatars/${author.id}/${author.avatar}.png?size=64`
                : undefined;

            showNotification({ title, body, icon });
        },
    },
});
