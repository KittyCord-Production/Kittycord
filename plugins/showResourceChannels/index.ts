import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const IS_GUILD_RESOURCE_CHANNEL = 1 << 7;

function unhideResource(ch: Record<string, any>): boolean {
    if (!ch || typeof ch.flags !== "number") return false;
    if ((ch.flags & IS_GUILD_RESOURCE_CHANNEL) !== 0) {
        ch.flags &= ~IS_GUILD_RESOURCE_CHANNEL;
        return true;
    }
    return false;
}

definePlugin({
    name: "ShowResourceChannels",
    description: "shows the channels hidden behind the server resources in the channel list",
    authors: [EquicordDevs.VillainsRule],
    tags: ["Servers"],

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.guilds)) return;
            let changed = false;
            for (const g of data.guilds) {
                if (!Array.isArray(g?.channels)) continue;
                for (const ch of g.channels) {
                    if (unhideResource(ch)) changed = true;
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (!Array.isArray(g?.channels)) return;
            let changed = false;
            for (const ch of g.channels) {
                if (unhideResource(ch)) changed = true;
            }
            if (changed) return g;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (unhideResource(ch)) return ch;
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (unhideResource(ch)) return ch;
        },
    },
});
