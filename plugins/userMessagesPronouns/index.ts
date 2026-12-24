import { addMessageDecoration } from "@api/MessageDecorations";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { UserProfileStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const AUTO_MODERATION_ACTION = 24;
const MAX_TRACKED = 500;

const settings = definePluginSettings({
    pronounsFormat: {
        type: OptionType.SELECT,
        description: "The format for pronouns to appear in chat",
        options: [
            { label: "Lowercase", value: "LOWERCASE", default: true },
            { label: "Capitalized", value: "CAPITALIZED" },
        ],
    },
    showSelf: {
        type: OptionType.BOOLEAN,
        description: "Enable or disable showing pronouns for yourself",
        default: true,
    },
});

let selfId: string | null = null;
const cache = new Map<string, string>(); // userId -> global raw pronouns ("" = none)
const guildPronouns = new Map<string, string>(); // `${guildId}:${userId}` -> guild profile pronouns
const decorations = new Map<string, () => void>();

function formatPronouns(raw: string): string {
    const cleaned = raw.trim().replace(/\n+/g, "");
    return settings.store.pronounsFormat === "LOWERCASE" ? cleaned.toLowerCase() : cleaned;
}

migratePluginSettings("UserMessagesPronouns", "PronounDB");

definePlugin({
    name: "UserMessagesPronouns",
    description: "Adds pronouns to chat user messages",
    authors: [Devs.Tyman, Devs.TheKodeToad, Devs.Ven, Devs.Elvyra],
    isVencord: true,
    tags: ["Chat", "Appearance"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
    },

    stop() {
        selfId = null;
        for (const dispose of decorations.values()) dispose();
        decorations.clear();
        cache.clear();
        guildPronouns.clear();
    },

    gateway: {
        READY(data: { user?: { id?: string; pronouns?: string }; user_profile?: { pronouns?: string } }) {
            if (typeof data?.user?.id === "string") {
                selfId = data.user.id;
                const ownPronouns = data.user_profile?.pronouns ?? data.user.pronouns;
                if (typeof ownPronouns === "string" && ownPronouns.trim()) {
                    cache.set(selfId, ownPronouns.trim());
                }
            }
        },
        USER_UPDATE(data: { id?: string; pronouns?: string }) {
            if (typeof data?.id === "string" && typeof data?.pronouns === "string") {
                cache.set(data.id, data.pronouns.trim());
            }
        },
        GUILD_MEMBER_UPDATE(data: { guild_id?: string; user?: { id?: string }; pronouns?: string }) {
            if (typeof data?.guild_id === "string" && typeof data?.user?.id === "string" && typeof data?.pronouns === "string") {
                const key = `${data.guild_id}:${data.user.id}`;
                const trimmed = data.pronouns.trim();
                if (trimmed) guildPronouns.set(key, trimmed);
                else guildPronouns.delete(key);
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const uid = msg?.author?.id;
            if (typeof msg?.id !== "string" || typeof uid !== "string" || msg.author?.bot || msg.author?.system || msg.type === AUTO_MODERATION_ACTION) return;
            const currentSelfId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            if (!settings.store.showSelf && uid === currentSelfId) return;

            const guildId = typeof msg.guild_id === "string" ? msg.guild_id : undefined;
            const memberPronouns = typeof msg.member?.pronouns === "string" ? msg.member.pronouns.trim() : "";
            if (guildId && memberPronouns) {
                guildPronouns.set(`${guildId}:${uid}`, memberPronouns);
            }
            const authorPronouns = typeof msg.author?.pronouns === "string" ? msg.author.pronouns.trim() : "";
            if (authorPronouns) {
                cache.set(uid, authorPronouns);
            }

            const guildScoped = UserProfileStore.getGuildMemberProfile(uid, guildId)?.pronouns || memberPronouns || (guildId ? guildPronouns.get(`${guildId}:${uid}`) : undefined);
            const raw = guildScoped || UserProfileStore.getUserProfile(uid)?.pronouns || cache.get(uid);
            if (!raw) return;
            const formatted = formatPronouns(raw);
            if (!formatted) return;

            if (decorations.size >= MAX_TRACKED) {
                const oldest = decorations.keys().next().value;
                if (oldest !== undefined) {
                    decorations.get(oldest)?.();
                    decorations.delete(oldest);
                }
            }
            decorations.get(msg.id)?.();
            decorations.set(msg.id, addMessageDecoration(`user-messages-pronouns-${msg.id}`, {
                label: formatted,
                color: "muted",
                messageId: msg.id,
                channelId: typeof msg.channel_id === "string" ? msg.channel_id : undefined,
            }, msg.id));
        },
    },
});
