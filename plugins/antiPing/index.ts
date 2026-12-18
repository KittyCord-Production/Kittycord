import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { sql, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORED = "servers";
const SILENCED_STORED = "silencedUsers";

const settings = definePluginSettings({
    everywhere: {
        type: OptionType.BOOLEAN,
        displayName: "Also hide @everyone and @here everywhere",
        description: "Hides them on every server, not only the ones you picked.",
        default: false,
    },
    servers: {
        type: OptionType.STRING,
        displayName: "Server IDs",
        description: "Servers where pings stay hidden, separated by commas. Right click a server to pick one instead.",
        default: "",
    },
    silencedUserIds: {
        type: OptionType.STRING,
        displayName: "Silenced user IDs",
        description: "Users whose pings stay hidden everywhere, separated by commas. Right click a person to pick one instead.",
        default: "",
    },
});

const roles = new Map<string, string[]>();
let removeGuild: (() => void) | null = null;
let removeUser: (() => void) | null = null;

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

function parseIds(raw: string): string[] {
    return raw.split(/\D+/).map(normalizeId).filter((id): id is string => id !== null);
}

function storedList(key: string): string[] {
    const raw = Storage.get<unknown>(key, []);
    if (!Array.isArray(raw)) return [];
    return raw.map(normalizeId).filter((id): id is string => id !== null);
}

function picked(): string[] {
    return storedList(STORED);
}

function silencedPicked(): string[] {
    return storedList(SILENCED_STORED);
}

function hidden(guild: string): boolean {
    const id = normalizeId(guild);
    if (!id) return false;
    return picked().includes(id) || parseIds(settings.store.servers).includes(id);
}

function silenced(author: string | null): boolean {
    if (!author) return false;
    return silencedPicked().includes(author) || parseIds(settings.store.silencedUserIds).includes(author);
}

function silencedList(): string[] {
    const list = silencedPicked();
    for (const id of parseIds(settings.store.silencedUserIds)) {
        if (!list.includes(id)) list.push(id);
    }
    return list;
}

function toggleSilenced(user: string) {
    let list = silencedPicked();
    const on = !list.includes(user);
    if (on) list.push(user);
    else list = list.filter(id => id !== user);
    Storage.set(SILENCED_STORED, list);
    showToast?.(
        on ? "Pings from this person are now hidden." : "Pings from this person are shown again.",
        on ? "success" : "info",
    );
}

function toggleGuild(guild: string) {
    const id = normalizeId(guild);
    if (!id) return;
    let list = picked();
    const on = !list.includes(id);
    if (on) list.push(id);
    else list = list.filter(entry => entry !== id);
    Storage.set(STORED, list);
    showToast?.(
        on ? "Anti Ping is on for this server." : "Anti Ping is off for this server.",
        on ? "success" : "info",
    );
}

function roleIds(value: unknown): string[] {
    if (!Array.isArray(value)) return [];
    return value.map(normalizeId).filter((id): id is string => id !== null);
}

async function loadRoles() {
    const me = normalizeId(UserStore.getCurrentUser()?.id);
    if (!me) return;
    let rows: Equicord.SqlRows;
    try {
        rows = await sql(
            "SELECT k, json_extract(CAST(v AS TEXT), '$.roles') FROM members WHERE k LIKE ?",
            [`%:${pad(me)}`],
        );
    } catch {
        return;
    }
    for (const row of rows.rows) {
        const key = row[0];
        const text = row[1];
        if (typeof key !== "string" || typeof text !== "string") continue;
        const at = key.indexOf(":");
        if (at === -1) continue;
        const guild = normalizeId(key.slice(0, at));
        if (!guild) continue;
        let list: string[] = [];
        try {
            const parsed = JSON.parse(text);
            if (Array.isArray(parsed)) list = parsed.map(normalizeId).filter((id): id is string => id !== null);
        } catch {
            list = [];
        }
        roles.set(guild, list);
    }
}

function silence(data: Record<string, any>): Record<string, any> {
    return { ...data, mention_everyone: false, mention_roles: [], mentions: [] };
}

function quiet(data: Record<string, any>, guild: string, me: string, all: boolean): Record<string, any> | undefined {
    const out: Record<string, any> = { ...data };
    let changed = false;
    if (all && data.mention_everyone === true) {
        out.mention_everyone = false;
        changed = true;
    }
    if (!hidden(guild)) return changed ? out : undefined;
    if (data.mention_everyone !== false) {
        out.mention_everyone = false;
        changed = true;
    }
    if ("mentions" in data) {
        const list = Array.isArray(data.mentions) ? data.mentions : null;
        if (list === null) {
            out.mentions = [];
            changed = true;
        } else {
            const kept = list.filter((user: any) => normalizeId(user?.id) !== me);
            if (kept.length !== list.length) {
                out.mentions = kept;
                changed = true;
            }
        }
    }
    if ("mention_roles" in data) {
        const list = Array.isArray(data.mention_roles) ? data.mention_roles : null;
        if (list === null) {
            out.mention_roles = [];
            changed = true;
        } else {
            const mine = new Set(roles.get(guild) ?? []);
            const kept = list.filter((role: unknown) => {
                const id = normalizeId(role);
                return id === null || !mine.has(id);
            });
            if (kept.length !== list.length) {
                out.mention_roles = kept;
                changed = true;
            }
        }
    }
    return changed ? out : undefined;
}

function rewrite(data: Record<string, any>): Record<string, any> | undefined {
    if (!isRecord(data)) return;
    const me = normalizeId(UserStore.getCurrentUser()?.id);
    if (!me) return;
    const author = normalizeId(data.author?.id);
    if (author === me) return;
    if (author && silenced(author)) return silence(data);
    const guild = normalizeId(data.guild_id);
    if (!guild) return;
    return quiet(data, guild, me, Boolean(settings.store.everywhere));
}

definePlugin({
    name: "AntiPing",
    description: "Hides ping badges, sounds and popups on chosen servers or from chosen people instead of muting them.",
    tags: ["Utility", "Notifications"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    async start() {
        roles.clear();
        removeGuild = addContextMenuItem("guild-context", {
            id: "anti-ping-guild",
            label: "Toggle Anti Ping",
            render: ({ guildId }) => {
                const id = normalizeId(guildId);
                return id ? { checked: hidden(id) } : null;
            },
            onClick(event) {
                if (event.guildId) toggleGuild(event.guildId);
            },
        });
        removeUser = addContextMenuItem("user-context", {
            id: "anti-ping-user",
            label: "Toggle silenced pings",
            render: ({ userId }) => {
                const id = normalizeId(userId);
                return id ? { checked: silencedList().includes(id) } : null;
            },
            onClick(event) {
                const id = normalizeId(event.userId);
                if (id) toggleSilenced(id);
            },
        });
        await loadRoles();
    },

    stop() {
        removeGuild?.();
        removeGuild = null;
        removeUser?.();
        removeUser = null;
        roles.clear();
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            return rewrite(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            return rewrite(data);
        },
    },

    gateway: {
        GUILD_CREATE() {
            void loadRoles();
        },
        READY_SUPPLEMENTAL() {
            void loadRoles();
        },
        GUILD_MEMBER_UPDATE(data: Record<string, any>) {
            const guild = normalizeId(data?.guild_id);
            if (!guild) return;
            const me = normalizeId(UserStore.getCurrentUser()?.id);
            const user = normalizeId(data?.user?.id);
            if (me && user === me) roles.set(guild, roleIds(data.roles));
        },
    },
});
