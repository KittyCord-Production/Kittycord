import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, MessageStore, SelectedChannelStore, sql } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STORED = "ranks";
const MAX_MEMBERS = 20_000;
const SAVE_MS = 10_000;
const ADMINISTRATOR = 1n << 3n;
const MODERATOR = (1n << 1n) | (1n << 2n) | (1n << 4n) | (1n << 5n) | (1n << 13n) | (1n << 28n) | (1n << 40n);
const MUTED = "#949ba4";

type Role = "owner" | "admin" | "mod";

type Server = {
    owner: string | null;
    roles: Map<string, bigint>;
};

const ROLE_LABELS: Record<Role, string> = {
    owner: "Owner",
    admin: "Admin",
    mod: "Mod",
};

const ROLE_ICONS: Record<Role, string> = {
    owner: "icons/Trophy.svg",
    admin: "icons/ShieldUser.svg",
    mod: "icons/ShieldUser.svg",
};

const servers = new Map<string, Server>();
const ranks = new Map<string, string[]>();
const loading = new Set<string>();
let dirty = false;
let timer: number | undefined;
let running = false;

const settings = definePluginSettings({
    messageHeaders: {
        type: OptionType.BOOLEAN,
        displayName: "Show in messages",
        description: "After the author's name, on Windows and Linux.",
        default: true,
        onChange: () => refreshIfRunning(),
    },
    memberList: {
        type: OptionType.BOOLEAN,
        displayName: "Show in the member list",
        description: "After each member's name.",
        default: true,
        onChange: () => refreshIfRunning(),
    },
    staff: {
        type: OptionType.BOOLEAN,
        displayName: "Admin and Mod tags",
        description: "Also tag people with admin or moderator permissions, not only the owner.",
        default: true,
        onChange: () => refreshIfRunning(),
    },
});

function isRecord(value: unknown): value is Record<string, any> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function normalizeId(value: unknown): string | null {
    if (typeof value === "number" && Number.isInteger(value) && value >= 0) return String(value);
    if (typeof value !== "string") return null;
    const text = value.trim();
    if (!/^\d+$/.test(text)) return null;
    return text.replace(/^0+/, "") || "0";
}

function pad(id: string): string {
    return id.padStart(20, "0");
}

function roleIds(value: unknown): string[] {
    if (!Array.isArray(value)) return [];
    return value.map(normalizeId).filter((id): id is string => id !== null);
}

function cellId(value: unknown): string | null {
    return normalizeId(value);
}

function cellBigInt(value: unknown): bigint | null {
    if (typeof value === "number") {
        return Number.isInteger(value) && value >= 0 ? BigInt(value) : null;
    }
    if (typeof value === "string" && /^\d+$/.test(value.trim())) return BigInt(value.trim());
    return null;
}

function rowText(rows: Equicord.SqlRows, column: string): string | null {
    const at = rows.columns.indexOf(column);
    if (at === -1) return null;
    const cell = rows.rows[0]?.[at];
    return typeof cell === "string" ? cell : null;
}

function parseJson(text: string): unknown {
    try {
        return JSON.parse(text);
    } catch {
        return undefined;
    }
}

async function row(table: "guilds" | "members", key: string): Promise<unknown> {
    try {
        const rows = await sql(`SELECT CAST(v AS TEXT) AS v FROM ${table} WHERE k = ? LIMIT 1`, [key]);
        const text = rowText(rows, "v");
        if (text === null) return undefined;
        return parseJson(text);
    } catch {
        return undefined;
    }
}

async function loadServer(guild: string) {
    if (servers.has(guild)) return;
    const json = await row("guilds", pad(guild));
    if (json === undefined || !running) return;
    const obj = isRecord(json) ? json : {};
    const props = obj.properties;
    const rawOwner = isRecord(props) && "owner_id" in props ? props.owner_id : obj.owner_id;
    const owner = normalizeId(rawOwner);
    const rawRoles = obj.roles;
    let list: unknown[] = [];
    if (Array.isArray(rawRoles)) list = rawRoles;
    else if (isRecord(rawRoles)) list = Object.values(rawRoles);
    const roleMap = new Map<string, bigint>();
    for (const role of list) {
        if (!isRecord(role)) continue;
        const id = normalizeId(role.id);
        const permissions = cellBigInt(role.permissions);
        if (id && permissions !== null) roleMap.set(id, permissions);
    }
    servers.set(guild, { owner, roles: roleMap });
}

async function allServers(): Promise<Map<string, Server>> {
    const found = new Map<string, Server>();
    let rows: Equicord.SqlRows;
    try {
        rows = await sql("SELECT g.k, json_extract(CAST(g.v AS TEXT), '$.properties.owner_id'), json_extract(r.value, '$.id'), json_extract(r.value, '$.permissions') FROM guilds g, json_each(CAST(g.v AS TEXT), '$.roles') r");
    } catch {
        return found;
    }
    for (const row of rows.rows) {
        const guild = cellId(row[0]);
        if (!guild) continue;
        let server = found.get(guild);
        if (!server) {
            server = { owner: cellId(row[1]), roles: new Map() };
            found.set(guild, server);
        }
        const role = cellId(row[2]);
        const permissions = cellBigInt(row[3]);
        if (role && permissions !== null) server.roles.set(role, permissions);
    }
    return found;
}

function loadRanks() {
    const raw = Storage.get<unknown>(STORED, {});
    if (!isRecord(raw)) return;
    for (const [key, value] of Object.entries(raw)) {
        const at = key.indexOf(":");
        if (at === -1) continue;
        const guild = normalizeId(key.slice(0, at));
        const user = normalizeId(key.slice(at + 1));
        if (!guild || !user) continue;
        ranks.set(`${guild}:${user}`, roleIds(value));
    }
}

function roleOf(guild: string, user: string): { known: boolean; role: Role | null; } {
    const server = servers.get(guild);
    if (!server) return { known: false, role: null };
    if (server.owner === user) return { known: true, role: "owner" };
    const held = ranks.get(`${guild}:${user}`);
    if (!held) return { known: false, role: null };
    let permissions = 0n;
    for (const role of [...held, guild]) {
        const granted = server.roles.get(role);
        if (granted !== undefined) permissions |= granted;
    }
    if ((permissions & ADMINISTRATOR) !== 0n) return { known: true, role: "admin" };
    if ((permissions & MODERATOR) !== 0n) return { known: true, role: "mod" };
    return { known: true, role: null };
}

function saveRanks() {
    if (!dirty) return;
    dirty = false;
    const out: Record<string, string[]> = {};
    for (const [key, roles] of ranks) {
        const at = key.indexOf(":");
        if (at === -1) continue;
        const found = roleOf(key.slice(0, at), key.slice(at + 1));
        if (found.known && found.role) out[key] = roles;
    }
    Storage.set(STORED, out);
}

function remember(guild: string, user: string, roles: string[]): boolean {
    const key = `${guild}:${user}`;
    const before = ranks.get(key);
    if (before && before.length === roles.length && before.every((id, index) => id === roles[index])) return false;
    if (ranks.size >= MAX_MEMBERS) ranks.clear();
    ranks.set(key, roles);
    dirty = true;
    return true;
}

function refreshVisuals(users?: Set<string>) {
    refreshMemberListDecorators();
    const channelId = SelectedChannelStore.getChannelId();
    if (!channelId) return;
    for (const message of MessageStore.getMessages(channelId, 50)) {
        if (typeof message?.id !== "string") continue;
        if (users && !users.has(normalizeId(message?.author?.id) ?? "")) continue;
        updateMessage(channelId, message.id, {});
    }
}

function refreshIfRunning() {
    if (running) refreshVisuals();
}

function refreshUsers(users: string[]) {
    if (users.length > 0) refreshVisuals(new Set(users));
}

function schedule(guild: string, user: string) {
    const key = `${guild}:${user}`;
    if (loading.has(key)) return;
    loading.add(key);
    void deferred(guild, user);
}

async function deferred(guild: string, user: string) {
    const key = `${guild}:${user}`;
    if (!servers.has(guild)) await loadServer(guild);
    const member = await row("members", `${pad(guild)}:${pad(user)}`);
    if (!running) return;
    loading.delete(key);
    if (!servers.has(guild)) return;
    if (!ranks.has(key)) {
        const roles = isRecord(member) ? roleIds(member.roles) : [];
        remember(guild, user, roles);
    }
    refreshUsers([user]);
}

function visibleRole(guild: string, user: string): Role | null {
    const found = roleOf(guild, user);
    if (!found.known) {
        schedule(guild, user);
        return null;
    }
    if (!found.role) return null;
    if (found.role !== "owner" && !settings.store.staff) return null;
    return found.role;
}

function listedMembers(json: Record<string, any>): Record<string, any>[] {
    if (Array.isArray(json.members)) return json.members.filter(isRecord);
    const members: Record<string, any>[] = [];
    if (!Array.isArray(json.ops)) return members;
    for (const op of json.ops) {
        if (!isRecord(op)) continue;
        if (Array.isArray(op.items)) {
            for (const item of op.items) {
                if (isRecord(item) && isRecord(item.member)) members.push(item.member);
            }
        } else if (isRecord(op.item) && isRecord(op.item.member)) {
            members.push(op.item.member);
        }
    }
    return members;
}

function readList(guild: string, json: Record<string, any>) {
    const changed: string[] = [];
    for (const member of listedMembers(json)) {
        const user = normalizeId(member.user?.id);
        if (!user) continue;
        if (remember(guild, user, roleIds(member.roles))) changed.push(user);
    }
    refreshUsers(changed);
}

async function reloadGuild(guild: string) {
    await loadServer(guild);
    if (running) refreshVisuals();
}

definePlugin({
    name: "UserTags",
    description: "Shows the owner, admins and mods next to names in the server you have open.",
    tags: ["Appearance", "Chat", "Roles", "Servers"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    async start() {
        running = true;
        dirty = false;
        servers.clear();
        ranks.clear();
        loading.clear();
        loadRanks();
        const loaded = await allServers();
        if (!running) return;
        for (const [guild, server] of loaded) {
            if (!servers.has(guild)) servers.set(guild, server);
        }
        timer = setInterval(() => {
            if (dirty) saveRanks();
        }, SAVE_MS);
        refreshVisuals();
    },

    stop() {
        running = false;
        if (timer !== undefined) {
            clearInterval(timer);
            timer = undefined;
        }
        if (dirty) saveRanks();
        servers.clear();
        ranks.clear();
        loading.clear();
        dirty = false;
    },

    renderMemberListDecorator({ type, user, guildId }) {
        if (!settings.store.memberList || type !== "guild") return null;
        const guild = normalizeId(guildId);
        const userId = normalizeId(user?.id);
        if (!guild || !userId) return null;
        const role = visibleRole(guild, userId);
        if (!role) return null;
        return { icon: ROLE_ICONS[role], text: ROLE_LABELS[role], color: MUTED };
    },

    renderMessageDecoration({ message }) {
        if (!settings.store.messageHeaders) return null;
        const channelId = typeof message?.channel_id === "string" ? message.channel_id : undefined;
        const guildRaw = typeof message?.guild_id === "string"
            ? message.guild_id
            : (channelId ? ChannelStore.getChannel(channelId)?.guild_id : undefined);
        const guild = normalizeId(guildRaw);
        const userId = normalizeId(message?.author?.id);
        if (!guild || !userId) return null;
        const role = visibleRole(guild, userId);
        if (!role) return null;
        return {
            type: "row",
            gap: 2,
            align: "center",
            children: [
                { type: "icon", icon: ROLE_ICONS[role], size: 14, color: MUTED },
                { type: "text", text: ROLE_LABELS[role], size: 12, color: MUTED },
            ],
        } satisfies Equicord.UiNode;
    },

    gateway: {
        GUILD_MEMBER_UPDATE(data: Record<string, any>) {
            const guild = normalizeId(data?.guild_id ?? data?.id);
            if (!guild) return;
            const user = normalizeId(data?.user?.id);
            if (!user) return;
            if (remember(guild, user, roleIds(data?.roles))) refreshUsers([user]);
        },
        GUILD_CREATE(data: Record<string, any>) {
            const guild = normalizeId(data?.guild_id ?? data?.id);
            if (!guild) return;
            servers.delete(guild);
            void reloadGuild(guild);
        },
        GUILD_MEMBER_LIST_UPDATE(data: Record<string, any>) {
            const guild = normalizeId(data?.guild_id);
            if (!guild) return;
            readList(guild, data);
        },
        GUILD_MEMBERS_CHUNK(data: Record<string, any>) {
            const guild = normalizeId(data?.guild_id);
            if (!guild) return;
            readList(guild, data);
        },
    },
});
