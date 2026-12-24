import { findGroupChildrenByChildId } from "@api/ContextMenu";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DefaultEngines: Record<string, string> = {
    Google: "https://www.google.com/search?q=",
    DuckDuckGo: "https://duckduckgo.com/?q=",
    Brave: "https://search.brave.com/search?q=",
    Bing: "https://www.bing.com/search?q=",
    Yahoo: "https://search.yahoo.com/search?p=",
    Yandex: "https://yandex.com/search/?text=",
    GitHub: "https://github.com/search?q=",
    Reddit: "https://www.reddit.com/search?q=",
    Wikipedia: "https://wikipedia.org/w/index.php?search=",
    Startpage: "https://www.startpage.com/sp/search?query=",
    Kagi: "https://kagi.com/search?q=",
};

function search(src: string, engine: string) {
    const targetUrl = engine + encodeURIComponent(src.trim());
    if (!/^https?:\/\//i.test(targetUrl) || !URL.canParse(targetUrl)) return;
    openExternal?.(targetUrl);
}

const settings = definePluginSettings({
    customEngineName: {
        description: "Name of the custom search engine",
        type: OptionType.STRING,
        default: "",
        placeholder: "Google",
    },
    customEngineURL: {
        displayName: "Custom Engine URL",
        description: "The URL of your Engine",
        type: OptionType.STRING,
        default: "",
        placeholder: "https://google.com/search?q=",
    },
    replacementEngine: {
        description: "Replace with a specific search engine instead of adding a menu",
        type: OptionType.SELECT,
        options: [
            { label: "Off", value: "off", default: true },
            { label: "Custom Engine", value: "custom" },
            ...Object.keys(DefaultEngines).map(engine => ({ label: engine, value: engine })),
        ],
    },
});

migratePluginSettings("ReplaceGoogleSearch", "Search");
definePlugin({
    name: "ReplaceGoogleSearch",
    description: "Replaces the Google search with different Engine(s)",
    authors: [Devs.Moxxie, Devs.Ethan],
    isVencord: true,
    tags: ["Utility", "Customisation"],
    settings,

    contextMenus: {
        message(children, { selectedText }) {
            if (!selectedText?.trim()) return;
            const group = findGroupChildrenByChildId("search-google", children);
            if (!group) return;
            const index = group.findIndex(row => row.id === "search-google" && row.native !== undefined);
            if (index < 0) return;

            const customEngineName = settings.store.customEngineName.trim();
            const customEngineURL = settings.store.customEngineURL.trim();
            const { replacementEngine } = settings.store;

            const hasCustomEngine = Boolean(customEngineName && customEngineURL);
            const hasValidReplacementEngine = replacementEngine !== "off" && !(replacementEngine === "custom" && !hasCustomEngine);

            const Engines = { ...DefaultEngines };
            if (hasCustomEngine) Engines[customEngineName] = customEngineURL;

            if (hasValidReplacementEngine) {
                const name = replacementEngine === "custom" ? customEngineName : replacementEngine;
                group[index] = {
                    id: "vc-search-custom-engine",
                    label: `Search with ${name}`,
                    onClick: () => search(selectedText, Engines[name]),
                };
                return;
            }

            group[index] = {
                id: "vc-search-text",
                label: "Search Text",
                icon: "icons/MagnifyingGlass.svg",
                children: Object.keys(Engines).map(engine => ({
                    id: `vc-search-content-${engine}`,
                    label: engine,
                    onClick: () => search(selectedText, Engines[engine]),
                })),
            };
        },
    },
});
