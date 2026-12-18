import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const TWITTER_FALLBACK = "fixupx.com";
const INSTAGRAM_FALLBACK = "kkinstagram.com";
const TIKTOK_FALLBACK = "tnktok.com";

const settings = definePluginSettings({
    twitter: {
        type: OptionType.BOOLEAN,
        displayName: "X / Twitter",
        description: "Rewrite x.com and twitter.com links.",
        default: true,
    },
    twitterDomain: {
        type: OptionType.SELECT,
        displayName: "X / Twitter mirror",
        description: "Preset replacement domain.",
        options: [
            { label: "fixupx.com", value: "fixupx.com", default: true },
            { label: "goyimx.com", value: "goyimx.com" },
            { label: "fxtwitter.com", value: "fxtwitter.com" },
            { label: "vxtwitter.com", value: "vxtwitter.com" },
            { label: "custom", value: "custom" },
        ],
    },
    customTwitterDomain: {
        type: OptionType.STRING,
        displayName: "Custom X / Twitter domain",
        description: "Overrides preset when non-empty (e.g. goyimx.com).",
        default: "",
    },
    instagram: {
        type: OptionType.BOOLEAN,
        displayName: "Instagram",
        description: "Rewrite instagram.com links.",
        default: true,
    },
    instagramDomain: {
        type: OptionType.SELECT,
        displayName: "Instagram mirror",
        description: "Preset replacement domain.",
        options: [
            { label: "kkinstagram.com", value: "kkinstagram.com", default: true },
            { label: "kirkstagram.com", value: "kirkstagram.com" },
            { label: "eeinstagram.com", value: "eeinstagram.com" },
            { label: "vxinstagram.com", value: "vxinstagram.com" },
            { label: "instagramez.com", value: "instagramez.com" },
            { label: "custom", value: "custom" },
        ],
    },
    customInstagramDomain: {
        type: OptionType.STRING,
        displayName: "Custom Instagram domain",
        description: "Overrides preset when non-empty.",
        default: "",
    },
    tiktok: {
        type: OptionType.BOOLEAN,
        displayName: "TikTok",
        description: "Rewrite tiktok.com links.",
        default: true,
    },
    tiktokDomain: {
        type: OptionType.SELECT,
        displayName: "TikTok mirror",
        description: "Preset replacement domain.",
        options: [
            { label: "tnktok.com", value: "tnktok.com", default: true },
            { label: "vxtiktok.com", value: "vxtiktok.com" },
            { label: "tfxktok.com", value: "tfxktok.com" },
            { label: "custom", value: "custom" },
        ],
    },
    customTiktokDomain: {
        type: OptionType.STRING,
        displayName: "Custom TikTok domain",
        description: "Overrides preset when non-empty.",
        default: "",
    },
    customRules: {
        type: OptionType.STRING,
        displayName: "Custom domain rewrites",
        description: "Comma-separated from=to pairs (e.g. reddit.com=rxddit.com, bsky.app=bskx.app).",
        default: "",
    },
});

type Options = {
    twitter: boolean;
    twitterDomain: string;
    customTwitterDomain: string;
    instagram: boolean;
    instagramDomain: string;
    customInstagramDomain: string;
    tiktok: boolean;
    tiktokDomain: string;
    customTiktokDomain: string;
    customRules: string;
};

function readOptions(): Options {
    const s = settings.store;
    return {
        twitter: s.twitter,
        twitterDomain: s.twitterDomain,
        customTwitterDomain: s.customTwitterDomain,
        instagram: s.instagram,
        instagramDomain: s.instagramDomain,
        customInstagramDomain: s.customInstagramDomain,
        tiktok: s.tiktok,
        tiktokDomain: s.tiktokDomain,
        customTiktokDomain: s.customTiktokDomain,
        customRules: s.customRules,
    };
}

function asciiLower(value: string): string {
    return value.replace(/[A-Z]/g, char => char.toLowerCase());
}

function cleanHost(value: string): string {
    const trimmed = value.trim();
    const lower = asciiLower(trimmed);
    const start = lower.startsWith("https://") ? 8 : lower.startsWith("http://") ? 7 : 0;
    const rest = trimmed.slice(start);
    const cut = rest.indexOf("/");
    return cut === -1 ? rest : rest.slice(0, cut);
}

function bareHost(lower: string): string {
    for (const prefix of ["www.", "m.", "mobile."]) {
        if (lower.startsWith(prefix)) return lower.slice(prefix.length);
    }
    return lower;
}

function isTwitterHost(lower: string): boolean {
    let bare = lower;
    if (bare.startsWith("www.")) bare = bare.slice(4);
    else if (bare.startsWith("mobile.")) bare = bare.slice(7);
    return bare === "twitter.com" || bare === "x.com";
}

function isInstagramHost(lower: string): boolean {
    let bare = lower;
    if (bare.startsWith("www.")) bare = bare.slice(4);
    else if (bare.startsWith("m.")) bare = bare.slice(2);
    return bare === "instagram.com";
}

function tiktokPrefix(lower: string): string | null {
    for (const prefix of ["www.", "m.", "vm.", "vt."]) {
        if (lower.startsWith(prefix)) {
            return lower.slice(prefix.length) === "tiktok.com" ? prefix : null;
        }
    }
    return null;
}

function pickDomain(custom: string, preset: string, fallback: string): string {
    const cleaned = cleanHost(custom);
    if (cleaned.length > 0) return cleaned;
    return preset === "custom" ? fallback : preset;
}

function parseRules(raw: string): Array<[string, string]> {
    const rules: Array<[string, string]> = [];
    for (const part of raw.split(",")) {
        const at = part.indexOf("=");
        if (at === -1) continue;
        const from = asciiLower(cleanHost(part.slice(0, at)));
        const to = cleanHost(part.slice(at + 1));
        if (from.length > 0 && to.length > 0) rules.push([from, to]);
    }
    return rules;
}

function rewriteHost(host: string, options: Options, rules: Array<[string, string]>): string | null {
    const lower = asciiLower(host);
    if (options.twitter && isTwitterHost(lower)) {
        return pickDomain(options.customTwitterDomain, options.twitterDomain, TWITTER_FALLBACK);
    }
    if (options.instagram && isInstagramHost(lower)) {
        return pickDomain(options.customInstagramDomain, options.instagramDomain, INSTAGRAM_FALLBACK);
    }
    if (options.tiktok) {
        const prefix = tiktokPrefix(lower);
        if (prefix !== null) {
            const target = pickDomain(options.customTiktokDomain, options.tiktokDomain, TIKTOK_FALLBACK);
            return `${prefix}${target}`;
        }
    }
    const bare = bareHost(lower);
    for (const [from, to] of rules) {
        if (lower === from || bare === from) return to;
    }
    return null;
}

function fixText(text: string, options: Options): string | null {
    const rules = parseRules(options.customRules);
    let out = "";
    let rest = text;
    let changed = false;
    while (true) {
        const lower = asciiLower(rest);
        const http = lower.indexOf("http://");
        const https = lower.indexOf("https://");
        let start = -1;
        if (http !== -1 && https !== -1) start = Math.min(http, https);
        else if (http !== -1) start = http;
        else if (https !== -1) start = https;
        if (start === -1) {
            out += rest;
            return changed ? out : null;
        }
        out += rest.slice(0, start);
        let at = start;
        while (at < rest.length) {
            const code = rest.charCodeAt(at);
            if (
                code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d || code === 0x0c
                || code === 0x3c || code === 0x3e || code === 0x28 || code === 0x29
            ) break;
            at++;
        }
        const url = rest.slice(start, at);
        const sep = url.indexOf("://");
        const schemeEnd = (sep === -1 ? 0 : sep) + 3;
        const off = url.slice(schemeEnd).search(/[/?#:]/);
        const hostEnd = off === -1 ? url.length : schemeEnd + off;
        const host = url.slice(schemeEnd, hostEnd);
        const next = rewriteHost(host, options, rules);
        const newUrl = next === null ? url : url.slice(0, schemeEnd) + next + url.slice(hostEnd);
        if (newUrl !== url) changed = true;
        out += newUrl;
        rest = rest.slice(at);
    }
}

definePlugin({
    name: "FixEmbeds",
    description: "Rewrites X, Instagram, TikTok and custom links for working embeds.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kittycord],
    settings,

    onBeforeMessageSend(_channelId, message) {
        if (typeof message.content !== "string" || !asciiLower(message.content).includes("http")) return;
        const fixed = fixText(message.content, readOptions());
        if (fixed !== null) message.content = fixed;
    },
});
