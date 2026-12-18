import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const USE_VAD = 1n << 25n;

function patchRole(r: Record<string, any> | undefined): boolean {
    if (!r || r.permissions === undefined || r.permissions === null) return false;
    try {
        const perms = BigInt(r.permissions);
        if ((perms & USE_VAD) === 0n) {
            r.permissions = (perms | USE_VAD).toString();
            return true;
        }
    } catch {
        // Ignore malformed bitfields.
    }
    return false;
}

function allowVadOnChannel(ch: Record<string, any> | undefined): boolean {
    if (!ch || !Array.isArray(ch.permission_overwrites)) return false;
    let changed = false;
    for (const ow of ch.permission_overwrites) {
        if (!ow) continue;
        try {
            const deny = BigInt(ow.deny ?? "0");
            if ((deny & USE_VAD) !== 0n) {
                ow.deny = (deny & ~USE_VAD).toString();
                changed = true;
            }
        } catch {
            // Ignore malformed bitfields.
        }
    }
    return changed;
}

function patchGuild(g: Record<string, any> | undefined): boolean {
    if (!g || typeof g !== "object") return false;
    let changed = false;
    if (Array.isArray(g.roles)) {
        for (const r of g.roles) {
            if (patchRole(r)) changed = true;
        }
    }
    if (Array.isArray(g.channels)) {
        for (const ch of g.channels) {
            if (allowVadOnChannel(ch)) changed = true;
        }
    }
    return changed;
}

definePlugin({
    name: "NoPushToTalk",
    description: "Bypasses the push-to-talk requirement for voice activity in channels that enforce it.",
    authors: [EquicordDevs.omaw],
    tags: ["Servers", "Voice"],

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.guilds)) return;
            let changed = false;
            for (const g of data.guilds) {
                if (patchGuild(g)) changed = true;
            }
            if (changed) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (patchGuild(g)) return g;
        },
        GUILD_UPDATE(g: Record<string, any>) {
            if (patchGuild(g)) return g;
        },
        GUILD_ROLE_CREATE(data: Record<string, any>) {
            if (patchRole(data?.role)) return data;
        },
        GUILD_ROLE_UPDATE(data: Record<string, any>) {
            if (patchRole(data?.role)) return data;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (allowVadOnChannel(ch)) return ch;
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (allowVadOnChannel(ch)) return ch;
        },
    },
});
