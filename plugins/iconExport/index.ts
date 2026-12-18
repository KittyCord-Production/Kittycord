import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const CDN = "https://cdn.discordapp.com";

type IconItem = {
    kind: string;
    id: string;
    name: string;
    url: string;
};

type Format = "markdown" | "json" | "urls";

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function text(value: Record<string, unknown>, key: string): string | undefined {
    const field = value[key];
    return typeof field === "string" ? field : undefined;
}

function emoji(value: unknown): IconItem | null {
    if (!isRecord(value)) return null;
    const id = text(value, "id");
    const name = text(value, "name");
    if (id === undefined || name === undefined) return null;
    const animated = value.animated === true;
    return {
        kind: "emoji",
        id,
        name,
        url: `${CDN}/emojis/${id}.${animated ? "gif" : "png"}`,
    };
}

function sticker(value: unknown): IconItem | null {
    if (!isRecord(value)) return null;
    const id = text(value, "id");
    const name = text(value, "name");
    if (id === undefined || name === undefined) return null;
    const raw = value.format_type;
    const formatType = typeof raw === "number" ? raw : typeof raw === "string" && /^\d+$/.test(raw) ? Number(raw) : NaN;
    if (!Number.isFinite(formatType)) return null;
    const extension = formatType === 3 ? "json" : formatType === 4 ? "gif" : "png";
    return {
        kind: "sticker",
        id,
        name,
        url: `${CDN}/stickers/${id}.${extension}`,
    };
}

function cell(value: string): string {
    return value.replace(/\|/g, "\\|");
}

function render(items: IconItem[], format: Format): string {
    if (format === "urls") return items.map(item => item.url).join("\n");
    if (format === "json") return JSON.stringify(items);
    const lines = [
        "| Preview | Type | Name | ID | URL |",
        "|---|---|---|---|---|",
    ];
    for (const item of items) {
        const preview = item.url.endsWith(".json") ? "" : `![](${item.url}?size=48)`;
        lines.push(`| ${preview} | ${item.kind} | ${cell(item.name)} | ${item.id} | ${item.url} |`);
    }
    return lines.join("\n");
}

async function list(path: string): Promise<unknown[] | null> {
    try {
        const { body } = await RestAPI.get({ url: path });
        return Array.isArray(body) ? body : null;
    } catch {
        return null;
    }
}

function formatOf(args: Equicord.CommandArgument[]): Format {
    const chosen = findOption<string>(args, "format", "markdown");
    if (chosen === "json") return "json";
    if (chosen === "urls") return "urls";
    return "markdown";
}

definePlugin({
    name: "IconExport",
    description: "Adds /icons to copy a list of this server's emojis and stickers as Markdown, JSON or links.",
    tags: ["Utility", "Servers", "Commands"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,

    commands: [
        {
            name: "icons",
            description: "Copy this server's emojis and stickers",
            inputType: ApplicationCommandInputType.BUILT_IN,
            options: [
                {
                    name: "format",
                    description: "How the list is written",
                    type: ApplicationCommandOptionType.STRING,
                    required: false,
                    choices: [
                        { name: "Markdown", value: "markdown" },
                        { name: "Json", value: "json" },
                        { name: "Urls", value: "urls" },
                    ],
                },
            ],
            async execute(args, ctx) {
                const reply = (content: string) => sendBotMessage(ctx.channel.id, { content });
                const guildId = typeof ctx.guild?.id === "string"
                    ? ctx.guild.id
                    : typeof ctx.channel.guild_id === "string" ? ctx.channel.guild_id : undefined;
                if (!guildId) {
                    reply("Open a server first.");
                    return;
                }
                const [emojisRaw, stickersRaw] = await Promise.all([
                    list(`/guilds/${guildId}/emojis`),
                    list(`/guilds/${guildId}/stickers`),
                ]);
                if (emojisRaw === null || stickersRaw === null) {
                    reply("Couldn't load this server's icons.");
                    return;
                }
                const emojis = emojisRaw.map(emoji).filter((item): item is IconItem => item !== null);
                const stickers = stickersRaw.map(sticker).filter((item): item is IconItem => item !== null);
                if (emojis.length === 0 && stickers.length === 0) {
                    reply("This server has no emojis or stickers.");
                    return;
                }
                copyToClipboard?.(render([...emojis, ...stickers], formatOf(args)));
                reply(`Copied ${emojis.length} emojis and ${stickers.length} stickers.`);
            },
        },
    ],
});
