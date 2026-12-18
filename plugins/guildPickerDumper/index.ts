import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, GuildStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { downloadToDownloads } from "@utils/native";
import definePlugin from "@utils/types";

const STICKER_EXT: Record<number, string> = {
    1: "png",
    2: "apng",
    3: "json",
    4: "gif",
};

interface DumpedAsset {
    kind: "emoji" | "sticker";
    id: string;
    name: string;
    filename: string;
    ext: string;
    url: string;
}

function sanitizeName(name: unknown, fallback: string): string {
    const raw = typeof name === "string" && name.trim() ? name.trim() : fallback;
    return raw.replace(/[<>:"/\\|?*]/g, "_");
}

function formatEmojiAssets(emojis: any[]): DumpedAsset[] {
    const out: DumpedAsset[] = [];
    for (const e of emojis) {
        if (!e?.id) continue;
        const id = String(e.id);
        const ext = e.animated ? "gif" : "png";
        const name = sanitizeName(e.name, "emoji");
        out.push({
            kind: "emoji",
            id,
            name,
            ext,
            filename: `${name}_${id}.${ext}`,
            url: `https://cdn.discordapp.com/emojis/${id}.${ext}?size=512&quality=lossless`,
        });
    }
    return out;
}

function formatStickerAssets(stickers: any[]): DumpedAsset[] {
    const out: DumpedAsset[] = [];
    for (const s of stickers) {
        if (!s?.id) continue;
        const id = String(s.id);
        const formatType = Number(s.format_type);
        const ext = STICKER_EXT[formatType] ?? "png";
        const name = sanitizeName(s.name, "sticker");
        const url = formatType === 3
            ? `https://cdn.discordapp.com/stickers/${id}.json`
            : `https://media.discordapp.net/stickers/${id}.${formatType === 2 ? "png" : ext}?size=4096&lossless=true`;
        out.push({
            kind: "sticker",
            id,
            name,
            ext,
            filename: `${name}_${id}.${ext}`,
            url,
        });
    }
    return out;
}

async function resolveGuildAssets(guildId: string, kind: "emojis" | "stickers" | "all", allowRest = true): Promise<DumpedAsset[]> {
    const guild = GuildStore.getGuild(guildId);
    const out: DumpedAsset[] = [];

    if (kind === "emojis" || kind === "all") {
        let emojis = Array.isArray(guild?.emojis) ? formatEmojiAssets(guild.emojis) : [];
        if (emojis.length === 0 && allowRest) {
            try {
                const res = await RestAPI.get<any[]>({ url: `/guilds/${guildId}/emojis` });
                if (Array.isArray(res.body)) emojis = formatEmojiAssets(res.body);
            } catch {
                // ignore
            }
        }
        out.push(...emojis);
    }

    if (kind === "stickers" || kind === "all") {
        let stickers = Array.isArray(guild?.stickers) ? formatStickerAssets(guild.stickers) : [];
        if (stickers.length === 0 && allowRest) {
            try {
                const res = await RestAPI.get<any[]>({ url: `/guilds/${guildId}/stickers` });
                if (Array.isArray(res.body)) stickers = formatStickerAssets(res.body);
            } catch {
                // ignore
            }
        }
        out.push(...stickers);
    }

    return out;
}

let active = false;
const cleanups: (() => void)[] = [];

definePlugin({
    name: "GuildPickerDumper",
    description: "Context menu to dump and download a server's emojis and stickers.",
    tags: ["Emotes", "Servers", "Utility"],
    authors: [EquicordDevs.Cortex, Devs.Samwich, EquicordDevs.Synth, Devs.thororen],

    start() {
        active = true;
        const dumpFromEvent = (kind: "emojis" | "stickers") => async (event: Equicord.UiClickEvent) => {
            const guildId = event.guildId || (event.channelId ? ChannelStore.getChannel(event.channelId)?.guild_id : undefined) || "";
            if (!guildId) return;
            const assets = await resolveGuildAssets(guildId, kind, true);
            if (!active) return;
            for (const asset of assets) downloadToDownloads?.(asset.url, asset.filename);
        };

        for (const navId of ["guild-context", "guild-header-popout"] as const) {
            cleanups.push(
                addContextMenuItem(navId, {
                    icon: "icons/Download.svg",
                    id: "emoji.download",
                    label: "Download Emojis",
                    onClick: dumpFromEvent("emojis"),
                }),
                addContextMenuItem(navId, {
                    icon: "icons/Download.svg",
                    id: "sticker.download",
                    label: "Download Stickers",
                    onClick: dumpFromEvent("stickers"),
                }),
            );
        }
    },

    stop() {
        active = false;
        while (cleanups.length) cleanups.pop()?.();
    },
});
