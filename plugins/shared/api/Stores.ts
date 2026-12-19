import { PermissionsBits } from "@utils/constants";

const { stores } = equicord;

export const sql = stores.sql;
export const UserStore = Object.freeze({ getCurrentUser: stores.me, getUser: stores.user });
export const GuildStore = Object.freeze({ getGuild: stores.guild, getGuilds: stores.guilds });
export const ChannelStore = Object.freeze({ getChannel: stores.channel, getChannels: stores.channels });
export const ReadStateStore = Object.freeze({ getReadStates: stores.readStates, getUnreadChannels: stores.unreadChannels });
export const SelectedChannelStore = Object.freeze({ getChannelId: stores.activeChannelId });
export const WindowStore = Object.freeze({ isFocused: stores.windowFocused });
export const RelationshipStore = Object.freeze({ getRelationship: stores.relationship, getFriends: stores.friends, getBlocked: stores.blocked });
export const VoiceStateStore = Object.freeze({ getVoiceStateForUser: stores.voiceState, getVoiceStatesForChannel: stores.voiceChannelUsers });
export const PresenceStore = Object.freeze({ getPresence: stores.presence, getStatus: stores.status });
export const MessageStore = Object.freeze({ getMessage: stores.message, getMessages: stores.messages });

const ALL_PERMISSIONS = (1n << 64n) - 1n;
const THREAD_TYPES = new Set([10, 11, 12]);

function toBits(value: unknown): bigint {
    try {
        return BigInt(String(value ?? 0));
    } catch {
        return 0n;
    }
}

function computePermissions(context: Record<string, any>, userId?: string): bigint | undefined {
    const isChannel = typeof context.type === "number";
    const guildId = isChannel ? context.guild_id : context.id;
    const guild = typeof guildId === "string" ? stores.guild(guildId) : undefined;
    const uid = userId ?? stores.me()?.id;
    if (!guild || !uid) return undefined;
    if (String(guild.owner_id ?? "") === uid) return ALL_PERMISSIONS;

    const member = (Array.isArray(guild.members) ? guild.members : [])
        .find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === uid);
    const roles: any[] = Array.isArray(guild.roles) ? guild.roles : [];
    const everyone = roles.find(r => String(r?.id ?? "") === guildId);
    if (!everyone || !Array.isArray(member?.roles)) return undefined;
    const roleIds = new Set<string>(member.roles.map(String));

    let perms = toBits(everyone.permissions);
    for (const r of roles) {
        if (roleIds.has(String(r?.id ?? ""))) perms |= toBits(r.permissions);
    }
    if ((perms & PermissionsBits.ADMINISTRATOR) !== 0n) return ALL_PERMISSIONS;
    if (!isChannel) return perms;

    const source = THREAD_TYPES.has(context.type) && context.parent_id
        ? stores.channel(context.parent_id) ?? context
        : context;
    const overwrites: any[] = Array.isArray(source.permission_overwrites) ? source.permission_overwrites : [];
    const everyoneOw = overwrites.find(ow => String(ow?.id ?? "") === guildId);
    if (everyoneOw) perms = (perms & ~toBits(everyoneOw.deny)) | toBits(everyoneOw.allow);

    let roleAllow = 0n;
    let roleDeny = 0n;
    for (const ow of overwrites) {
        const id = String(ow?.id ?? "");
        if (id === guildId || !roleIds.has(id) || (ow.type !== 0 && ow.type !== "role")) continue;
        roleAllow |= toBits(ow.allow);
        roleDeny |= toBits(ow.deny);
    }
    perms = (perms & ~roleDeny) | roleAllow;

    const memberOw = overwrites.find(ow => String(ow?.id ?? "") === uid && (ow.type === 1 || ow.type === "member"));
    if (memberOw) perms = (perms & ~toBits(memberOw.deny)) | toBits(memberOw.allow);
    return perms;
}

function can(permission: bigint, context: Record<string, any> | undefined, userId?: string): boolean {
    const perms = context && computePermissions(context, userId);
    return perms !== undefined && (perms & permission) === permission;
}

export const PermissionStore = Object.freeze({ can, computePermissions });
