import { sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { getDebugInfo } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    addFreakyEnding: {
        type: OptionType.BOOLEAN,
        description: "Add 👅 or ❤️ at the end",
        default: false,
    },
    uwuEveryMessage: {
        description: "Make every single message uwuified",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: false,
    },
    uwuEverything: {
        description: "Makes *all* text uwuified - really bad idea",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
});

const charMap: Record<string, string> = {
    q: "𝓺", w: "𝔀", e: "𝓮", r: "𝓻", t: "𝓽", y: "𝔂", u: "𝓾", i: "𝓲", o: "𝓸", p: "𝓹",
    a: "𝓪", s: "𝓼", d: "𝓭", f: "𝓯", g: "𝓰", h: "𝓱", j: "𝓳", k: "𝓴", l: "𝓵", z: "𝔃",
    x: "𝔁", c: "𝓬", v: "𝓿", b: "𝓫", n: "𝓷", m: "𝓶", Q: "𝓠", W: "𝓦", E: "𝓔", R: "𝓡",
    T: "𝓣", Y: "𝓨", U: "𝓤", I: "𝓘", O: "𝓞", P: "𝓟", A: "𝓐", S: "𝓢", D: "𝓓", F: "𝓕",
    G: "𝓖", H: "𝓗", J: "𝓙", K: "𝓚", L: "𝓛", Z: "𝓩", X: "𝓧", C: "𝓒", V: "𝓥", B: "𝓑",
    N: "𝓝", M: "𝓜",
};

const morseMap: Record<string, string> = {
    A: ".-", B: "-...", C: "-.-.", D: "-..", E: ".", F: "..-.",
    G: "--.", H: "....", I: "..", J: ".---", K: "-.-", L: ".-..",
    M: "--", N: "-.", O: "---", P: ".--.", Q: "--.-", R: ".-.",
    S: "...", T: "-", U: "..-", V: "...-", W: ".--", X: "-..-",
    Y: "-.--", Z: "--..",
    "0": "-----", "1": ".----", "2": "..---", "3": "...--", "4": "....-",
    "5": ".....", "6": "-....", "7": "--...", "8": "---..", "9": "----.",
    " ": "/",
};
const reverseMorse: Record<string, string> = Object.fromEntries(Object.entries(morseMap).map(([k, v]) => [v, k]));

const endings = [
    "rawr x3", "OwO", "UwU", "o.O", "-.-", ">w<", "(⑅˘꒳˘)", "(ꈍᴗꈍ)", "(˘ω˘)", "(U ᵕ U❁)",
    "σωσ", "òωó", "(///ˬ///✿)", "(U ﹏ U)", "( ͡o ω ͡o )", "ʘwʘ", ":3", ":3", ":3", "XD",
    "nyaa~~", "mya", ">_<", "😳", "🥺", "😳😳😳", "rawr", "^^", "^^;;", "(ˆ ﻌ ˆ)♡",
    "^•ﻌ•^", "/(^•ω•^)", "(✿oωo)",
];

const uwuReplacements: [string, string][] = [
    ["small", "smol"], ["cute", "kawaii"], ["fluff", "floof"], ["love", "luv"],
    ["stupid", "baka"], ["what", "nani"], ["meow", "nya"], ["hello", "hewwo"],
];

const kaomoji: Record<string, string> = {
    lenny: "( ͡° ͜ʖ ͡°)",
    dissatisfaction: "＞﹏＜",
    smug: "ಠ_ಠ",
    happy: "ヽ(´▽`)/",
    crying: "ಥ_ಥ",
    angry: "ヽ(｀Д´)ﾉ",
    anger: "ヽ(ｏ`皿′ｏ)ﾉ",
    joy: "<(￣︶￣)>",
    blush: "૮ ˶ᵔ ᵕ ᵔ˶ ა",
    confused: "(•ิ_•ิ)?",
    sleeping: "(ᴗ_ᴗ)",
    laughing: "o(≧▽≦)o",
    giving: "(ﾉ◕ヮ◕)ﾉ*:･ﾟ✧",
    peace: "✌(◕‿-)✌",
    ending1: "Ꮺ ָ࣪ ۰ ͙⊹",
    uwu: "(>⩊<)",
    comfy: "(─‿‿─)♡",
    lovehappy: "(*≧ω≦*)",
    loveee: "(⁄ ⁄>⁄ ▽ ⁄<⁄ ⁄)",
    give: "(ノ= ⩊ = )ノ",
    lovegive: "ღゝ◡╹)ノ♡",
    music: "(￣▽￣)/♫•¨•.¸¸♪",
    stars: ".𖥔 ݁ ˖๋ ࣭ ⭑",
    lovegiving: "⸜(｡˃ ᵕ ˂ )⸝♡",
    shrug: "¯\\_(ツ)_/¯",
};

const RESTRICTED_GUILD_IDS = new Set(["1173279886065029291", "1015060230222131221"]);
const FAVORITE_GIFS_KEY = "MoreCommands_seenGifs";
const GIF_URL_RE = /https?:\/\/[^\s<>"]+(?:\.gif(?:\?[^\s<>"]*)?|tenor\.com\/view\/[^\s<>"]+|giphy\.com\/gifs\/[^\s<>"]+|media\.tenor\.com\/[^\s<>"]+)/gi;

let selfId: string | null = null;
let startedAt = Date.now();
let running = false;
const activeTimers = new Set<number>();

function schedule(fn: () => void, ms: number): void {
    const id = setTimeout(() => {
        activeTimers.delete(id);
        fn();
    }, ms);
    activeTimers.add(id);
}

function clearTimers(): void {
    for (const id of activeTimers) clearTimeout(id);
    activeTimers.clear();
}

function mock(input: string): string {
    let out = "";
    for (let i = 0; i < input.length; i++) {
        out += i % 2 ? input[i].toUpperCase() : input[i].toLowerCase();
    }
    return out;
}

function makeFreaky(text: string): string {
    let out = (text.trim() || "freaky").split("").map(c => charMap[c] || c).join("");
    if (settings.store.addFreakyEnding) out += Math.random() < 0.25 ? " 👅" : " ❤️";
    return out;
}

function isMorse(text: string): boolean {
    return /^[.\-/ ]+$/.test(text);
}

function toMorse(text: string): string {
    return text.toUpperCase().split("").map(ch => morseMap[ch] ?? "").join(" ");
}

function fromMorse(text: string): string {
    const raw = text.split(" ").map(code => reverseMorse[code] ?? "").join("").toLowerCase();
    return raw.charAt(0).toUpperCase() + raw.slice(1);
}

function uwuify(message: string): string {
    const words = message.match(/\S+|\s+/g);
    if (!words) return "";
    let answer = "";
    for (const w of words) {
        if (w.split("").every(ch => ch === w[0]) || w.startsWith("https://")) {
            answer += w;
            continue;
        }
        let replaced = false;
        let next = w;
        for (const [from, to] of uwuReplacements) {
            const re = new RegExp(`\\b${from}\\b`, "gi");
            const updated = next.replace(re, to);
            if (updated !== next) {
                next = updated;
                replaced = true;
            }
        }
        answer += replaced ? next : w.replace(/n(?=[aeo])/g, "ny").replace(/l|r/g, "w");
    }
    return `${answer} ${endings[Math.floor(Math.random() * endings.length)]}`;
}

function calculateAffinityScore(affinity: Record<string, any>): number {
    const weights = {
        friend: 0.15,
        dm: 0.30,
        vc: 0.25,
        serverMsg: 0.20,
        communication: 0.10,
    };
    let score = 0;
    if (affinity.is_friend ?? affinity.isFriend) score += weights.friend * 100;
    score += Number(affinity.dm_probability ?? affinity.dmProbability ?? 0) * weights.dm * 100;
    score += Number(affinity.vc_probability ?? affinity.vcProbability ?? 0) * weights.vc * 100;
    score += Number(affinity.server_message_probability ?? affinity.serverMessageProbability ?? 0) * weights.serverMsg * 100;
    score += Number(affinity.communication_probability ?? affinity.communicationProbability ?? 0) * weights.communication * 100;
    return Math.round(Math.min(100, Math.max(0, score)) * 100) / 100;
}

function extractUrlsFromProto(base64: string): string[] {
    try {
        const raw = atob(base64);
        const matches = raw.match(/https:\/\/[a-zA-Z0-9._~:/?#[\]@!$&'()*+,;=%-]+/g) ?? [];
        const gifs = matches.filter(u =>
            /\.gif(?:$|\?)|tenor\.com|giphy\.com|klipy\.com|media\.discordapp\.net/i.test(u)
        );
        return [...new Set(gifs)];
    } catch {
        return [];
    }
}

function recordSeenGifs(text: string): void {
    const found = text.match(GIF_URL_RE);
    if (!found?.length) return;
    const saved = Storage.get<string[]>(FAVORITE_GIFS_KEY, []);
    const merged = [...new Set([...found, ...(Array.isArray(saved) ? saved : [])])].slice(0, 100);
    Storage.set(FAVORITE_GIFS_KEY, merged);
}

async function sendChannelText(channelId: string, content: string): Promise<void> {
    if (!running) return;
    await RestAPI.post({
        url: `/channels/${channelId}/messages`,
        body: { content },
    });
}

const kaomojiCommands: Equicord.SlashCommand[] = Object.entries(kaomoji)
    .filter(([name]) => name !== "shrug")
    .map(([name, face]) => ({
    name,
    description: name === "lenny" ? "Sends a lenny face" : face,
    usage: `/${name} [message]`,
    execute(ctx) {
        const arg = ctx.rawArgs.trim();
        return { content: arg ? `${arg} ${face}` : face };
    },
}));

const coreCommands: Equicord.SlashCommand[] = [
    {
        name: "systeminfo",
        description: "Shows system information",
        usage: "/systeminfo",
        execute() {
            const dbg = getDebugInfo?.();
            if (!dbg) {
                return { reply: "Failed to fetch system information" };
            }
            const info = [
                `> **Platform**: ${dbg.os} (${dbg.arch})`,
                `> **Client**: Kittycord ${dbg.equicordVersion} (${dbg.gitHash})`,
                `> **Plugins**: ${dbg.enabledCount}/${dbg.totalPlugins} enabled`,
                `> **Commands**: ${dbg.commandCount}`,
            ].join("\n");
            return { content: info };
        },
    },
    {
        name: "getuptime",
        description: "Returns the system uptime",
        usage: "/getuptime",
        execute() {
            const mins = Math.floor((Date.now() - startedAt) / 60000);
            return { content: `> **System Uptime**: ${mins} minutes` };
        },
    },
    {
        name: "gettime",
        description: "Returns the current server time",
        usage: "/gettime",
        execute() {
            return { content: `> **Current Time**: ${new Date().toLocaleString()}` };
        },
    },
    {
        name: "choose",
        description: "Randomly chooses from provided options",
        usage: "/choose <option1, option2, ...>",
        execute(ctx) {
            const choices = ctx.rawArgs.split(",").map(c => c.trim()).filter(Boolean);
            if (!choices.length) return { reply: "Usage: /choose <option1, option2, ...>" };
            return { content: `I choose: ${choices[Math.floor(Math.random() * choices.length)]}` };
        },
    },
    {
        name: "rolldice",
        description: "Roll a die with the specified number of sides",
        usage: "/rolldice [sides]",
        execute(ctx) {
            const sides = Math.max(2, parseInt(ctx.rawArgs.trim() || "6", 10) || 6);
            return { content: `You rolled a ${Math.floor(Math.random() * sides) + 1}!` };
        },
    },
    {
        name: "flipcoin",
        description: "Flips a coin and returns heads or tails",
        usage: "/flipcoin",
        execute() {
            return { content: `The coin landed on: ${Math.random() < 0.5 ? "Heads" : "Tails"}` };
        },
    },
    {
        name: "ask",
        description: "Ask a yes/no question and get an answer",
        usage: "/ask <question>",
        execute(ctx) {
            const question = ctx.rawArgs.trim();
            if (!question) return { reply: "Usage: /ask <question>" };
            const responses = ["Yes", "No", "Maybe", "Ask again later", "Definitely not", "It is certain"];
            return { content: `${question} - ${responses[Math.floor(Math.random() * responses.length)]}` };
        },
    },
    {
        name: "randomanimal",
        description: "Get a random cat or dog picture",
        usage: "/randomanimal <cat|dog>",
        execute(ctx) {
            const animal = (ctx.args[0] || "cat").toLowerCase();
            const url = animal === "dog"
                ? "https://api.thedogapi.com/v1/images/search"
                : animal === "cat"
                    ? "https://api.thecatapi.com/v1/images/search"
                    : "";
            if (!url) return { reply: "Usage: /randomanimal <cat|dog>" };
            void fetch(url)
                .then(async res => {
                    if (!running) return;
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const data = await res.json<Array<{ url?: string }>>();
                    const img = data?.[0]?.url;
                    if (!img) throw new Error("Empty result");
                    await sendChannelText(ctx.channelId, img);
                })
                .catch(() => {
                    if (running) sendBotMessage(ctx.channelId, `Sorry, couldn't fetch a ${animal} picture right now 😿`);
                });
            return { cancel: true };
        },
    },
    {
        name: "randomnumber",
        description: "Generates a random number between two values",
        usage: "/randomnumber <min> <max>",
        execute(ctx) {
            const a = parseInt(ctx.args[0] ?? "", 10);
            const b = parseInt(ctx.args[1] ?? "", 10);
            const min = Number.isFinite(a) ? a : 0;
            const max = Number.isFinite(b) ? b : 100;
            const lo = Math.min(min, max);
            const hi = Math.max(min, max);
            return {
                content: `Random number between ${lo} and ${hi}: ${Math.floor(Math.random() * (hi - lo + 1)) + lo}`,
            };
        },
    },
    {
        name: "transform",
        description: "Transform your text with the specified option",
        usage: "/transform <toLowerCase|toUpperCase|toLocaleLowerCase|toLocaleUpperCase|same> [--repeat=N] [--reverse] [--normalize=NFC|NFD|NFKC|NFKD] <text>",
        execute(ctx) {
            const mode = ctx.args[0] ?? "";
            const valid = ["toLowerCase", "toUpperCase", "toLocaleLowerCase", "toLocaleUpperCase", "same"];
            if (!valid.includes(mode)) {
                return { reply: "Usage: /transform <toLowerCase|toUpperCase|toLocaleLowerCase|toLocaleUpperCase|same> [--repeat=N] [--reverse] [--normalize=NFC|NFD|NFKC|NFKD] <text>" };
            }
            let repeat = 1;
            let reverse = false;
            let normalize: "NFC" | "NFD" | "NFKC" | "NFKD" | undefined;
            const textParts: string[] = [];
            for (const token of ctx.args.slice(1)) {
                if (token.startsWith("--repeat=")) {
                    const n = parseInt(token.slice(9), 10);
                    if (Number.isFinite(n) && n >= 1) repeat = Math.min(n, 50);
                } else if (token === "--reverse") {
                    reverse = true;
                } else if (token.startsWith("--normalize=")) {
                    const form = token.slice(12).toUpperCase();
                    if (form === "NFC" || form === "NFD" || form === "NFKC" || form === "NFKD") normalize = form;
                } else {
                    textParts.push(token);
                }
            }
            let text = textParts.join(" ");
            if (!text) return { reply: "Provide text to transform." };
            if (mode !== "same") {
                text = (text as any)[mode]?.call(text) ?? text;
            }
            if (normalize) text = text.normalize(normalize);
            if (reverse) text = text.split("").reverse().join("");
            return { content: text.repeat(repeat) };
        },
    },
    {
        name: "wordcount",
        description: "Counts the number of words in a message",
        usage: "/wordcount <message>",
        execute(ctx) {
            const trimmed = ctx.rawArgs.trim();
            if (!trimmed) return { reply: "Usage: /wordcount <message>" };
            const count = trimmed.split(/\s+/).filter(Boolean).length;
            return { reply: `The message contains ${count} words.` };
        },
    },
    {
        name: "countdown",
        description: "Starts a countdown from a specified number",
        usage: "/countdown <1-10>",
        execute(ctx) {
            const parsed = parseInt(ctx.args[0] || "5", 10);
            const start = Math.min(parsed, 10);
            if (!Number.isFinite(start) || start < 1) {
                return { reply: "Please provide a valid number between 1 and 10!" };
            }
            sendBotMessage(ctx.channelId, `Starting countdown from ${start}...`);
            for (let i = start; i >= 0; i--) {
                const step = start - i + 1;
                const value = i;
                schedule(() => {
                    sendBotMessage(ctx.channelId, value === 0 ? "🎉 Go! 🎉" : `${value}...`);
                }, step * 1000);
            }
            return { cancel: true };
        },
    },
    {
        name: "nekos",
        description: "Send Neko",
        usage: "/nekos",
        execute(ctx) {
            void fetch("https://nekos.best/api/v2/neko")
                .then(async res => {
                    if (!running) return;
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const data = await res.json<{ results?: Array<{ url?: string }> }>();
                    const url = data?.results?.[0]?.url;
                    if (!url) throw new Error("Empty result");
                    await sendChannelText(ctx.channelId, url);
                })
                .catch(() => {
                    if (running) sendBotMessage(ctx.channelId, "Failed to fetch a neko image.");
                });
            return { cancel: true };
        },
    },
    {
        name: "anime-boys",
        description: "Send cute anime boys",
        usage: "/anime-boys [cat]",
        execute(ctx) {
            const cat = ctx.args[0]?.toLowerCase() === "cat" || ctx.args[0]?.toLowerCase() === "true";
            const sub = cat ? "animecatboys" : "cuteanimeboys";
            void fetch(`https://www.reddit.com/r/${sub}/top.json?limit=100&t=all`)
                .then(async res => {
                    if (!running) return;
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const data = await res.json<{ data?: { children?: Array<{ data?: { url?: string } }> } }>();
                    const children = data?.data?.children ?? [];
                    if (!children.length) throw new Error("Empty result");
                    const chosen = children[Math.floor(Math.random() * children.length)]?.data?.url;
                    if (!chosen) throw new Error("No URL");
                    await sendChannelText(ctx.channelId, chosen);
                })
                .catch(() => {
                    if (running) sendBotMessage(ctx.channelId, "Failed to fetch image from Reddit.");
                });
            return { cancel: true };
        },
    },
    {
        name: "ping",
        description: "Pings the bot to check if it's responding",
        usage: "/ping",
        execute() {
            return { reply: "Pong!" };
        },
    },
    {
        name: "echo",
        description: "Sends a message as Clyde (locally)",
        usage: "/echo [message]",
        execute(ctx) {
            return { reply: ctx.rawArgs.trim() || "(empty)" };
        },
    },
    {
        name: "mock",
        description: "mOcK PeOpLe",
        usage: "/mock <message>",
        execute(ctx) {
            const arg = ctx.rawArgs.trim();
            if (!arg) return { reply: "Usage: /mock <message>" };
            return { content: mock(arg) };
        },
    },
    {
        name: "slap",
        description: "Slap someone/something.",
        usage: "/slap <victim>",
        execute(ctx) {
            const victim = ctx.rawArgs.trim();
            if (!victim) return { reply: "Usage: /slap <victim>" };
            const uid = selfId || (UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()!.id) : null);
            const actor = uid ? `<@${uid}>` : "Someone";
            return { content: `${actor} slaps ${victim} around a bit with a large trout` };
        },
    },
    {
        name: "freaky",
        description: "it's freaky.",
        usage: "/freaky <message>",
        execute(ctx) {
            return { content: makeFreaky(ctx.rawArgs) };
        },
    },
    {
        name: "morse",
        description: "Translate to or from Morse code",
        usage: "/morse <text>",
        execute(ctx) {
            const arg = ctx.rawArgs.trim();
            if (!arg) return { reply: "Usage: /morse <text>" };
            return { content: isMorse(arg) ? fromMorse(arg) : toMorse(arg) };
        },
    },
    {
        name: "uwuify",
        description: "uwuifies your messages",
        usage: "/uwuify <message>",
        execute(ctx) {
            const arg = ctx.rawArgs.trim();
            if (!arg) return { reply: "Usage: /uwuify <message>" };
            return { content: uwuify(arg) };
        },
    },
    {
        name: "gifroulette",
        description: "Tempt fate and send a gif",
        usage: "/gifroulette",
        execute(ctx) {
            const guildId = String(ChannelStore.getChannel(ctx.channelId)?.guild_id ?? "");
            if (RESTRICTED_GUILD_IDS.has(guildId)) {
                return { reply: "This command is restricted in this server." };
            }
            void RestAPI.get<{ settings?: string }>("/users/@me/settings-proto/2")
                .then(async res => {
                    if (!running) return;
                    let gifs = typeof res?.body?.settings === "string" ? extractUrlsFromProto(res.body.settings) : [];
                    if (!gifs.length) {
                        const saved = Storage.get<string[]>(FAVORITE_GIFS_KEY, []);
                        if (Array.isArray(saved)) gifs = saved;
                    }
                    if (!gifs.length) {
                        sendBotMessage(ctx.channelId, "No favorite GIFs found.");
                        return;
                    }
                    const chosen = gifs[Math.floor(Math.random() * gifs.length)];
                    await sendChannelText(ctx.channelId, chosen);
                })
                .catch(() => {
                    if (!running) return;
                    const saved = Storage.get<string[]>(FAVORITE_GIFS_KEY, []);
                    if (Array.isArray(saved) && saved.length) {
                        const chosen = saved[Math.floor(Math.random() * saved.length)];
                        void sendChannelText(ctx.channelId, chosen).catch(() => {});
                    } else {
                        sendBotMessage(ctx.channelId, "No favorite GIFs found.");
                    }
                });
            return { cancel: true };
        },
    },
    {
        name: "friendcloud",
        description: "Display user you most interact with in a cloud",
        usage: "/friendcloud [count]",
        execute(ctx) {
            const count = ctx.args[0] !== undefined ? parseInt(ctx.args[0], 10) : 25;
            if (!Number.isFinite(count) || count < 1) {
                return { reply: "The count must be 1 or higher!" };
            }
            void RestAPI.get<{ user_affinities?: any[]; affinities?: any[] }>("/users/@me/affinities/users")
                .then(res => {
                    if (!running) return;
                    const affinities = Array.isArray(res?.body?.user_affinities)
                        ? res.body.user_affinities
                        : Array.isArray(res?.body?.affinities)
                            ? res.body.affinities
                            : Array.isArray(res?.body)
                                ? res.body
                                : [];
                    if (!affinities.length) {
                        sendBotMessage(
                            ctx.channelId,
                            "No affinities found. Check your privacy settings (https://support.discord.com/hc/en-us/articles/21864805694999-Data-Used-to-Improve-Discord).",
                        );
                        return;
                    }
                    const ranked = affinities
                        .map((e: any) => {
                            const uid = String(e.user_id ?? e.otherUserId ?? "");
                            const u = uid ? UserStore.getUser(uid) : undefined;
                            const label = u?.global_name || u?.globalName || u?.username || (uid ? `<@${uid}>` : "");
                            return {
                                uid,
                                label,
                                affinity: typeof e.affinity === "number" ? Math.round(e.affinity * 100) / 100 : calculateAffinityScore(e),
                            };
                        })
                        .filter(x => x.uid)
                        .sort((a, b) => b.affinity - a.affinity)
                        .slice(0, count);
                    if (!ranked.length) {
                        sendBotMessage(
                            ctx.channelId,
                            "No valid users found in affinities. Check your privacy settings.",
                        );
                        return;
                    }
                    const lines = ranked.map((u, idx) => `${idx + 1}. ${u.label} (${u.affinity})`);
                    sendBotMessage(ctx.channelId, `Top ${ranked.length} interacted users:\n${lines.join("\n")}`);
                })
                .catch(() => {
                    if (running) sendBotMessage(ctx.channelId, "Failed to fetch user affinities.");
                });
            return { cancel: true };
        },
    },
    {
        name: "imgtogif",
        description: "Allows you to turn an image to a gif",
        usage: "/imgtogif <image_url> [width] [height]",
        execute(ctx) {
            const url = ctx.args[0]?.trim();
            if (!url) return { reply: "No Image specified! Usage: /imgtogif <image_url> [width] [height]" };
            return { reply: "Image-to-GIF canvas encoding is not available in Phoenix native runtime." };
        },
    },
];

definePlugin({
    name: "MoreCommands",
    description: "Adds various fun and useful commands",
    authors: [Devs.Arjix, Devs.amy, Devs.Samu, EquicordDevs.zyqunix, EquicordDevs.ShadyGoat, Devs.thororen, Devs.Korbo, Devs.nyx, Devs.Samwich, EquicordDevs.Fafa, Devs.JacobTm, EquicordDevs.voidbbg],
    tags: ["Commands", "Fun", "Shortcuts"],
    settings,
    commands: [...coreCommands, ...kaomojiCommands],

    start() {
        running = true;
        startedAt = Date.now();
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
    },

    stop() {
        running = false;
        clearTimers();
        selfId = null;
    },

    gateway: {
        READY(data: { user?: { id?: string } }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
        },
        MESSAGE_CREATE(data: { author?: { id?: string }; content?: string }) {
            if (typeof data?.content === "string" && selfId && data.author?.id === selfId) {
                recordSeenGifs(data.content);
            }
        },
    },

    onBeforeMessageSend(_channelId, message) {
        if (message.content.trim().startsWith("/")) return;
        if (settings.store.uwuEveryMessage && message.content?.trim()) {
            message.content = uwuify(message.content);
        }
    },

    onBeforeMessageEdit(_channelId, _messageId, message) {
        if (settings.store.uwuEveryMessage && message.content) {
            message.content = uwuify(message.content);
        }
    },
});
