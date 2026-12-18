import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const LIKELY_SPAMMER_FLAG = 1 << 20;

function clearSpammerFlag(user: any): boolean {
    if (!user || typeof user !== "object") return false;
    let changed = false;
    if (typeof user.flags === "number" && (user.flags & LIKELY_SPAMMER_FLAG) !== 0) {
        user.flags &= ~LIKELY_SPAMMER_FLAG;
        changed = true;
    }
    if (typeof user.public_flags === "number" && (user.public_flags & LIKELY_SPAMMER_FLAG) !== 0) {
        user.public_flags &= ~LIKELY_SPAMMER_FLAG;
        changed = true;
    }
    return changed;
}

function scrubMessage(msg: any): boolean {
    if (!msg || typeof msg !== "object") return false;
    let changed = clearSpammerFlag(msg.author);
    if (clearSpammerFlag(msg.member?.user)) changed = true;
    if (clearSpammerFlag(msg.interaction?.user)) changed = true;
    if (clearSpammerFlag(msg.interaction_metadata?.user)) changed = true;
    if (msg.referenced_message) {
        if (scrubMessage(msg.referenced_message)) changed = true;
    }
    if (Array.isArray(msg.mentions)) {
        for (const u of msg.mentions) {
            if (clearSpammerFlag(u)) changed = true;
        }
    }
    if (Array.isArray(msg.message_snapshots)) {
        for (const snap of msg.message_snapshots) {
            if (scrubMessage(snap?.message)) changed = true;
        }
    }
    return changed;
}

function scrubMembers(members: any): boolean {
    if (!Array.isArray(members)) return false;
    let changed = false;
    for (const m of members) {
        if (clearSpammerFlag(m?.user)) changed = true;
    }
    return changed;
}

function scrubUsers(users: any): boolean {
    if (!Array.isArray(users)) return false;
    let changed = false;
    for (const u of users) {
        if (clearSpammerFlag(u)) changed = true;
    }
    return changed;
}

definePlugin({
    name: "ILoveSpam",
    description: "Do not hide messages from 'likely spammers'",
    authors: [Devs.botato, Devs.Nyako],
    isVencord: true,
    tags: ["Utility", "Chat"],

    gatewayBefore: {
        MESSAGE_CREATE(data: any) {
            if (scrubMessage(data)) return data;
        },
        MESSAGE_UPDATE(data: any) {
            if (scrubMessage(data)) return data;
        },
        USER_UPDATE(data: any) {
            if (clearSpammerFlag(data)) return data;
        },
        RELATIONSHIP_ADD(data: any) {
            if (clearSpammerFlag(data?.user)) return data;
        },
        CHANNEL_CREATE(data: any) {
            if (scrubUsers(data?.recipients)) return data;
        },
        CHANNEL_UPDATE(data: any) {
            if (scrubUsers(data?.recipients)) return data;
        },
        GUILD_MEMBER_ADD(data: any) {
            if (clearSpammerFlag(data?.user)) return data;
        },
        GUILD_MEMBER_UPDATE(data: any) {
            if (clearSpammerFlag(data?.user)) return data;
        },
        GUILD_MEMBERS_CHUNK(data: any) {
            if (scrubMembers(data?.members)) return data;
        },
        GUILD_CREATE(data: any) {
            if (scrubMembers(data?.members)) return data;
        },
        GUILD_MEMBER_LIST_UPDATE(data: any) {
            if (!Array.isArray(data?.ops)) return;
            let changed = false;
            for (const op of data.ops) {
                if (clearSpammerFlag(op?.item?.member?.user)) changed = true;
                if (Array.isArray(op?.items)) {
                    for (const entry of op.items) {
                        if (clearSpammerFlag(entry?.member?.user)) changed = true;
                    }
                }
            }
            if (changed) return data;
        },
        PRESENCE_UPDATE(data: any) {
            if (clearSpammerFlag(data?.user)) return data;
        },
        VOICE_STATE_UPDATE(data: any) {
            if (clearSpammerFlag(data?.member?.user)) return data;
        },
        READY(data: any) {
            let changed = scrubUsers(data?.users);
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (scrubMembers(g?.members)) changed = true;
                }
            }
            if (Array.isArray(data?.private_channels)) {
                for (const c of data.private_channels) {
                    if (scrubUsers(c?.recipients)) changed = true;
                }
            }
            if (Array.isArray(data?.relationships)) {
                for (const r of data.relationships) {
                    if (clearSpammerFlag(r?.user)) changed = true;
                }
            }
            if (changed) return data;
        },
    },
});
