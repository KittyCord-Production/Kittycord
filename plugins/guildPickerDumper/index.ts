import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { saveBytes, zipSync } from "@api/Files";
import { RestAPI } from "@api/RestAPI";
import { GuildStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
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
            url: `https://media.discordapp.net/emojis/${id}.${ext}?size=512&quality=lossless`,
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
        const url = `https://media.discordapp.net/stickers/${id}.${formatType === 2 ? "png" : ext}?size=4096&lossless=true`;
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

async function dumpGuildAssets(guildId: string, kind: "emojis" | "stickers"): Promise<void> {
    const assets = await resolveGuildAssets(guildId, kind, true);
    try {
        const results = await Promise.all(assets.map(async asset => {
            let { filename } = asset;
            let response = await fetch(asset.url);
            if (asset.ext === "apng" && (!response.ok || response.headers.get("content-type")?.includes("text"))) {
                const gifResponse = await fetch(`https://media.discordapp.net/stickers/${asset.id}.gif?size=4096&lossless=true`);
                if (gifResponse.ok && !gifResponse.headers.get("content-type")?.includes("text")) {
                    response = gifResponse;
                    filename = `${asset.name}_${asset.id}.gif`;
                }
            }
            return [filename, await response.bytes()] as const;
        }));
        await saveBytes(`${sanitizeName(GuildStore.getGuild(guildId)?.name, guildId)}-${kind}.zip`, zipSync(Object.fromEntries(results)));
    } catch (err) {
        log.error(err);
    }
}

const Patch: NavContextMenuPatchCallback = (children, { guildId }) => {
    if (!guildId) return;
    const group = findGroupChildrenByChildId("privacy", children) ?? children;
    group.push(
        { id: "emoji.download", label: "Download Emojis", onClick: () => dumpGuildAssets(guildId, "emojis") },
        { id: "sticker.download", label: "Download Stickers", onClick: () => dumpGuildAssets(guildId, "stickers") },
    );
};

definePlugin({
    name: "GuildPickerDumper",
    description: "Context menu to dump and download a server's emojis and stickers.",
    tags: ["Emotes", "Servers", "Utility"],
    authors: [EquicordDevs.Cortex, Devs.Samwich, EquicordDevs.Synth, Devs.thororen],
    contextMenus: {
        "guild-context": Patch,
        "guild-header-popout": Patch,
    },
});
