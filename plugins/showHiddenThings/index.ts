import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const MODERATE_MEMBERS = 1n << 40n;
const MANAGE_GUILD = 1n << 5n;

const settings = definePluginSettings({
    showTimeouts: {
        type: OptionType.BOOLEAN,
        description: "Show member timeout icons in chat.",
        default: true,
        restartNeeded: true,
    },
    showInvitesPaused: {
        type: OptionType.BOOLEAN,
        description: "Show the invites paused tooltip in the server list.",
        default: true,
        restartNeeded: true,
    },
    showModView: {
        type: OptionType.BOOLEAN,
        description: "Show the member mod view context menu item in all servers.",
        default: true,
        restartNeeded: true,
    },
});

function extraBits(): bigint {
    let extra = 0n;
    if (settings.store.showTimeouts || settings.store.showModView) extra |= MODERATE_MEMBERS;
    if (settings.store.showInvitesPaused) extra |= MANAGE_GUILD;
    return extra;
}

function patchRole(r: Record<string, any>, extra: bigint): boolean {
    if (!r || r.permissions === undefined || extra === 0n) return false;
    try {
        const p = BigInt(r.permissions);
        if ((p & extra) !== extra) {
            r.permissions = (p | extra).toString();
            return true;
        }
    } catch {}
    return false;
}

function grantReadOnlyModBits(g: Record<string, any>): boolean {
    if (!Array.isArray(g?.roles)) return false;
    const extra = extraBits();
    if (extra === 0n) return false;
    let changed = false;
    for (const r of g.roles) {
        if (patchRole(r, extra)) changed = true;
    }
    return changed;
}

definePlugin({
    name: "ShowHiddenThings",
    description: "Displays various hidden & moderator-only things regardless of permissions.",
    authors: [Devs.Dolfies],
    isVencord: true,
    tags: ["Servers", "Utility"],
    settings,

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.guilds)) return;
            let changed = false;
            for (const g of data.guilds) {
                if (grantReadOnlyModBits(g)) changed = true;
            }
            if (changed) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (grantReadOnlyModBits(g)) return g;
        },
        GUILD_UPDATE(g: Record<string, any>) {
            if (grantReadOnlyModBits(g)) return g;
        },
        GUILD_ROLE_CREATE(data: Record<string, any>) {
            if (patchRole(data?.role, extraBits())) return data;
        },
        GUILD_ROLE_UPDATE(data: Record<string, any>) {
            if (patchRole(data?.role, extraBits())) return data;
        },
    },
});
