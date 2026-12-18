import { ApplicationCommandInputType } from "@api/Commands";
import { saveJson } from "@api/Files";
import { showNotification } from "@api/Notifications";
import { definePluginSettings, Settings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { getUserSettings, getUserSettingsProto, onUserSettingsChange } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STORAGE_KEY = "favoriteGifs";
const MEDIA_URL_RE = /https?:\/\/[^\s"'<>\\)\x00-\x1f]+/gi;
const GIF_LIKE_RE = /\.(?:gif|gifv|mp4|webm|webp)(?:\?|$)|tenor\.com|giphy\.com|discordapp\.(?:com|net)\/attachments|media\.tenor\.com/i;

function extractGifUrlsFromText(text: string): string[] {
    const found: string[] = [];
    const matches = text.match(MEDIA_URL_RE) ?? [];
    for (const raw of matches) {
        const cleaned = raw.replace(/[\x00-\x1f]+$/g, "");
        if (GIF_LIKE_RE.test(cleaned)) found.push(cleaned);
    }
    return found;
}

function extractGifUrlsFromProto(base64: unknown): string[] {
    if (typeof base64 !== "string" || !base64.trim()) return [];
    try {
        const decoded = atob(base64);
        return extractGifUrlsFromText(decoded);
    } catch {
        return [];
    }
}

function loadGifs(): string[] {
    const raw = Storage.get<unknown>(STORAGE_KEY, []);
    return Array.isArray(raw) ? raw.filter((x): x is string => typeof x === "string") : [];
}

function addGifs(urls: string[]): number {
    const set = new Set(loadGifs());
    let added = 0;
    for (const u of urls) {
        if (!set.has(u)) {
            set.add(u);
            added++;
        }
    }
    if (added > 0) Storage.set(STORAGE_KEY, [...set]);
    return added;
}

function harvestCurrentUserSettings(): void {
    const proto = getUserSettingsProto();
    if (proto) addGifs(extractGifUrlsFromProto(proto));
    const all = getUserSettings();
    if (all) addGifs(extractGifUrlsFromText(JSON.stringify(all)));
}

function getAllGifUrls(): string[] {
    harvestCurrentUserSettings();
    return loadGifs();
}

async function saveContentToFile(content: string, filename: string): Promise<void> {
    try {
        if (!await saveJson(filename, content)) return;
        showNotification({
            title: "Save Favorite GIFs",
            body: `Saved GIFs successfully as ${filename}`,
            color: "positive",
        });
    } catch {
        showNotification({
            title: "Save Favorite GIFs",
            body: "Failed to save GIFs",
            color: "danger",
        });
    }
}

async function saveAllGifs(): Promise<void> {
    const filename = `favorite-gifs-${new Date().toISOString().split("T")[0]}.txt`;
    const gifUrls = getAllGifUrls();

    if (gifUrls.length === 0) {
        showNotification({ title: "Save Favorite GIFs", body: "No favorite GIFs found..?" });
        return;
    }

    await saveContentToFile(gifUrls.join("\n"), filename);
}

async function saveWorkingGifs(): Promise<void> {
    const gifUrls = getAllGifUrls();
    if (gifUrls.length === 0) {
        showNotification({ title: "Save Favorite GIFs", body: "No favorite GIFs found?" });
        return;
    }

    showNotification({
        title: "Save Favorite GIFs",
        body: `Testing ${gifUrls.length} GIFs.. This may take a moment...`,
    });

    const workingUrls: string[] = [];
    const CONCURRENCY = 8;
    let cursor = 0;
    const workers = Array.from({ length: Math.min(CONCURRENCY, gifUrls.length) }, async () => {
        while (cursor < gifUrls.length) {
            const url = gifUrls[cursor++];
            if (!url.startsWith("https://")) continue;
            try {
                const res = await fetch(url, { method: "HEAD" });
                if (res.ok) workingUrls.push(url);
            } catch {
                try {
                    const res = await fetch(url);
                    if (res.ok) workingUrls.push(url);
                } catch { }
            }
        }
    });
    await Promise.all(workers);

    if (workingUrls.length === 0) {
        showNotification({
            title: "Save Favorite GIFs",
            body: "None of your saved GIFs appear to be working.",
        });
        return;
    }

    const filename = `working-gifs-${new Date().toISOString().split("T")[0]}.txt`;
    await saveContentToFile(workingUrls.join("\n"), filename);

    showNotification({
        title: "Save Favorite GIFs",
        body: `Filtered ${gifUrls.length - workingUrls.length} possibly broken GIFs. Saved ${workingUrls.length} working GIFs.`,
        color: "positive",
    });
}

let removeSettingsWatch: (() => void) | null = null;

const settings = definePluginSettings({
    showToolboxButton: {
        description: "Show 'Save Favorite GIFs' button in Kittycord Toolbox (Requires Reload)",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
        hidden: () => !Settings.plugins.KittycordToolbox?.enabled,
    },
});

definePlugin({
    name: "SaveFavoriteGIFs",
    description: "Export favorited GIF urls",
    authors: [Devs.thororen],
    tags: ["Emotes", "Utility"],
    settings,

    toolboxActions: settings.store.showToolboxButton
        ? {
            "Save Favorite GIFs"() {
                void saveAllGifs();
            },
        }
        : undefined,

    start() {
        harvestCurrentUserSettings();
        removeSettingsWatch = onUserSettingsChange(data => {
            if (typeof data?.settings === "string") {
                addGifs(extractGifUrlsFromProto(data.settings));
            }
        });
    },

    stop() {
        removeSettingsWatch?.();
        removeSettingsWatch = null;
    },

    gateway: {
        USER_SETTINGS_PROTO_UPDATE(data: Record<string, any>) {
            const proto = data?.settings?.proto ?? data?.proto;
            if (typeof proto === "string") addGifs(extractGifUrlsFromProto(proto));
        },
    },

    onBeforeRestRequest(req) {
        if (req.method === "PATCH" && req.url.includes("/users/@me/settings-proto") && req.body) {
            if (typeof req.body.settings === "string") {
                addGifs(extractGifUrlsFromProto(req.body.settings));
            }
            const raw = JSON.stringify(req.body);
            addGifs(extractGifUrlsFromText(raw));
        }
    },

    commands: [
        {
            name: "savegifs",
            description: "Save all favorite GIF urls to a text file",
            inputType: ApplicationCommandInputType.BUILT_IN,
            execute: saveAllGifs,
        },
        {
            name: "saveworkinggifs",
            description: "Test all favorite GIFs and only save the ones that are still working",
            inputType: ApplicationCommandInputType.BUILT_IN,
            execute: saveWorkingGifs,
        },
    ],
});
