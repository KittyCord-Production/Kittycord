import { ApplicationCommandInputType } from "@api/Commands";
import { saveBytes } from "@api/Files";
import { showNotification } from "@api/Notifications";
import { definePluginSettings, Settings } from "@api/Settings";
import { FrecencyStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

async function saveContentToFile(content: string, filename: string): Promise<void> {
    try {
        if (!await saveBytes(filename, new TextEncoder().encode(content))) return;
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

async function getGifUrls(): Promise<string[]> {
    return Object.keys((await FrecencyStore.load()).favoriteGifs.gifs);
}

async function saveAllGifs(): Promise<void> {
    const filename = `favorite-gifs-${new Date().toISOString().split("T")[0]}.txt`;
    const gifUrls = await getGifUrls();

    if (gifUrls.length === 0) {
        showNotification({ title: "Save Favorite GIFs", body: "No favorite GIFs found..?" });
        return;
    }

    await saveContentToFile(gifUrls.join("\n"), filename);
}

async function saveWorkingGifs(): Promise<void> {
    const gifUrls = await getGifUrls();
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
