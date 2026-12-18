import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let selfId: string | null = null;

function currentSelfId(): string | null {
    if (selfId) return selfId;
    const id = UserStore.getCurrentUser()?.id;
    return typeof id === "string" ? id : null;
}

function stripProfileObject(profile: Record<string, any> | undefined): boolean {
    if (!profile || typeof profile !== "object") return false;
    let changed = false;
    if (profile.theme_colors !== undefined && profile.theme_colors !== null) {
        delete profile.theme_colors;
        changed = true;
    }
    if (profile.profile_effect !== undefined && profile.profile_effect !== null) {
        delete profile.profile_effect;
        changed = true;
    }
    if (profile.banner_color !== undefined && profile.banner_color !== null) {
        delete profile.banner_color;
        changed = true;
    }
    return changed;
}

function stripUserTheme(u: Record<string, any> | undefined): boolean {
    if (!u || typeof u !== "object") return false;
    const me = currentSelfId();
    if (me && u.id === me) return false;
    let changed = false;
    if (u.theme_colors !== undefined && u.theme_colors !== null) {
        delete u.theme_colors;
        changed = true;
    }
    if (u.profile_effect !== undefined && u.profile_effect !== null) {
        delete u.profile_effect;
        changed = true;
    }
    if (u.banner_color !== undefined && u.banner_color !== null) {
        delete u.banner_color;
        changed = true;
    }
    if (stripProfileObject(u.user_profile)) changed = true;
    if (stripProfileObject(u.guild_member_profile)) changed = true;
    return changed;
}

function stripMemberTheme(m: Record<string, any> | undefined): boolean {
    if (!m || typeof m !== "object") return false;
    const me = currentSelfId();
    const uid = m.user?.id ?? m.user_id;
    if (me && uid === me) return false;
    let changed = stripUserTheme(m.user);
    if (stripProfileObject(m.user_profile)) changed = true;
    if (stripProfileObject(m.guild_member_profile)) changed = true;
    return changed;
}

function stripChannelRecipients(ch: Record<string, any> | undefined): boolean {
    if (!ch || !Array.isArray(ch.recipients)) return false;
    let changed = false;
    for (const r of ch.recipients) {
        if (stripUserTheme(r)) changed = true;
    }
    return changed;
}

function stripMessageThemes(msg: Record<string, any> | undefined): boolean {
    if (!msg || typeof msg !== "object") return false;
    let changed = false;
    if (stripUserTheme(msg.author)) changed = true;
    if (stripMemberTheme(msg.member)) changed = true;
    if (Array.isArray(msg.mentions)) {
        for (const u of msg.mentions) {
            if (stripUserTheme(u)) changed = true;
        }
    }
    if (msg.referenced_message && typeof msg.referenced_message === "object") {
        if (stripUserTheme(msg.referenced_message.author)) changed = true;
        if (stripMemberTheme(msg.referenced_message.member)) changed = true;
    }
    return changed;
}

definePlugin({
    name: "NoProfileThemes",
    description: "Completely removes Nitro profile themes from everyone but yourself",
    authors: [Devs.TheKodeToad],
    isVencord: true,
    tags: ["Appearance"],

    start() {
        const id = UserStore.getCurrentUser()?.id;
        selfId = typeof id === "string" ? id : null;
    },

    stop() {
        selfId = null;
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            let changed = false;
            if (Array.isArray(data?.users)) {
                for (const u of data.users) {
                    if (stripUserTheme(u)) changed = true;
                }
            }
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) {
                    if (stripChannelRecipients(ch)) changed = true;
                }
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (Array.isArray(g?.members)) {
                        for (const m of g.members) {
                            if (stripMemberTheme(m)) changed = true;
                        }
                    }
                }
            }
            if (Array.isArray(data?.merged_members)) {
                for (const guildMembers of data.merged_members) {
                    if (!Array.isArray(guildMembers)) continue;
                    for (const m of guildMembers) {
                        if (stripMemberTheme(m)) changed = true;
                    }
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (!Array.isArray(g?.members)) return;
            let changed = false;
            for (const m of g.members) {
                if (stripMemberTheme(m)) changed = true;
            }
            if (changed) return g;
        },
        GUILD_MEMBERS_CHUNK(chunk: Record<string, any>) {
            if (!Array.isArray(chunk?.members)) return;
            let changed = false;
            for (const m of chunk.members) {
                if (stripMemberTheme(m)) changed = true;
            }
            if (changed) return chunk;
        },
        GUILD_MEMBER_LIST_UPDATE(update: Record<string, any>) {
            if (!Array.isArray(update?.ops)) return;
            let changed = false;
            for (const op of update.ops) {
                if (!op || typeof op !== "object") continue;
                if (Array.isArray(op.items)) {
                    for (const entry of op.items) {
                        if (stripMemberTheme(entry?.member)) changed = true;
                    }
                }
                if (op.item && stripMemberTheme(op.item.member)) {
                    changed = true;
                }
            }
            if (changed) return update;
        },
        GUILD_MEMBER_ADD(m: Record<string, any>) {
            if (stripMemberTheme(m)) return m;
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            if (stripMemberTheme(m)) return m;
        },
        USER_UPDATE(u: Record<string, any>) {
            if (stripUserTheme(u)) return u;
        },
        PRESENCE_UPDATE(p: Record<string, any>) {
            if (stripUserTheme(p?.user)) return p;
        },
        RELATIONSHIP_ADD(r: Record<string, any>) {
            if (stripUserTheme(r?.user)) return r;
        },
        RELATIONSHIP_UPDATE(r: Record<string, any>) {
            if (stripUserTheme(r?.user)) return r;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (stripChannelRecipients(ch)) return ch;
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (stripChannelRecipients(ch)) return ch;
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (stripMessageThemes(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (stripMessageThemes(msg)) return msg;
        },
    },
});
