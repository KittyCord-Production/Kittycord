import * as Storage from "@api/Storage";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin from "@utils/types";

const CLEAR_URLS_JSON_URL = "https://raw.githubusercontent.com/ClearURLs/Rules/master/data.min.json";

interface Provider {
    urlPattern: string;
    rules?: string[];
    rawRules?: string[];
    exceptions?: string[];
}

interface ClearUrlsData {
    providers: Record<string, Provider>;
}

interface RuleSet {
    urlPattern: RegExp;
    rules?: RegExp[];
    rawRules?: RegExp[];
    exceptions?: RegExp[];
}

let rules: RuleSet[] = [];
let runId = 0;

function compile(pattern: string) {
    try {
        return [new RegExp(pattern, "i")];
    } catch {
        log.warn(`skipped a rule that does not compile: ${pattern}`);
        return [];
    }
}

function createRules(data: ClearUrlsData) {
    if (!data?.providers || typeof data.providers !== "object") return;
    rules = [];
    for (const provider of Object.values(data.providers)) {
        if (!provider || typeof provider.urlPattern !== "string") continue;
        const [urlPattern] = compile(provider.urlPattern);
        if (!urlPattern) continue;
        rules.push({
            urlPattern,
            rules: provider.rules?.flatMap(compile),
            rawRules: provider.rawRules?.flatMap(compile),
            exceptions: provider.exceptions?.flatMap(compile),
        });
    }
}

function replacer(match: string) {
    let url: URL;
    try {
        url = new URL(match);
    } catch {
        return match;
    }

    if (url.searchParams.entries().next().done) return match;

    rules.forEach(({ urlPattern, exceptions, rawRules, rules }) => {
        if (!urlPattern.test(url.href) || exceptions?.some(ex => ex.test(url.href))) return;

        const toDelete: string[] = [];
        if (rules) {
            url.searchParams.forEach((_, param) => {
                if (rules.some(rule => rule.test(param))) toDelete.push(param);
            });
        }
        toDelete.forEach(param => url.searchParams.delete(param));

        let cleanedUrl = url.href;
        rawRules?.forEach(rawRule => {
            cleanedUrl = cleanedUrl.replace(rawRule, "");
        });
        try {
            url = new URL(cleanedUrl);
        } catch {
            // Keep prior valid URL if a rawRule produced an invalid URL
        }
    });

    return url.toString();
}

function cleanMessage(msg: { content: string; }) {
    if (/http(s)?:\/\//.test(msg.content)) {
        msg.content = msg.content.replace(/(https?:\/\/[^\s<]+[^<.,:;"'>)|\]\s])/g, replacer);
    }
}

definePlugin({
    name: "ClearURLs",
    description: "Automatically removes tracking elements from URLs you send",
    authors: [Devs.adryd, Devs.thororen],
    isVencord: true,
    tags: ["Privacy", "Utility"],
    async start() {
        const myRun = ++runId;
        const cached = Storage.get<string | undefined>("rules");
        if (cached) {
            try {
                createRules(JSON.parse(cached));
            } catch (e) {
                log.warn(`cached rules could not be parsed: ${e instanceof Error ? e.message : e}`);
            }
        }
        try {
            const res = await fetch(CLEAR_URLS_JSON_URL);
            if (!res.ok) throw new Error(`status ${res.status}`);
            const text = await res.text();
            if (myRun !== runId) return;
            createRules(JSON.parse(text));
            Storage.set("rules", text);
        } catch (e) {
            log.warn(`rules could not be updated: ${e instanceof Error ? e.message : e}`);
        }
    },
    stop() {
        runId++;
        rules = [];
    },
    onBeforeMessageSend(_, msg) {
        cleanMessage(msg);
    },
    onBeforeMessageEdit(_cid, _mid, msg) {
        cleanMessage(msg);
    },
});
