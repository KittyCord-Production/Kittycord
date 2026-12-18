import { ApplicationCommandOptionType, findOption } from "@api/Commands";
import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const searchEngines: Record<string, string> = {
    Google: "https://www.google.com/search?q=",
    Bing: "https://www.bing.com/search?q=",
    Yahoo: "https://search.yahoo.com/search?p=",
    DuckDuckGo: "https://duckduckgo.com/?q=",
    Baidu: "https://www.baidu.com/s?wd=",
    Yandex: "https://yandex.com/search/?text=",
    Ecosia: "https://www.ecosia.org/search?q=",
    Ask: "https://www.ask.com/web?q=",
    AOL: "https://search.aol.com/aol/search?q=",
    LetMeGoogleThatForYou: "https://letmegooglethat.com/?q=",
};

const settings = definePluginSettings({
    hyperlink: {
        type: OptionType.BOOLEAN,
        description: "If the sent link should hyperlink with the query as the label",
        default: false,
    },
    embed: {
        type: OptionType.BOOLEAN,
        description: "If the sent link should render an embed",
        default: true,
    },
    defaultEngine: {
        type: OptionType.SELECT,
        description: "The search engine to use",
        options: [
            { label: "Google", value: "Google", default: true },
            { label: "Bing", value: "Bing" },
            { label: "Yahoo", value: "Yahoo" },
            { label: "DuckDuckGo", value: "DuckDuckGo" },
            { label: "Baidu", value: "Baidu" },
            { label: "Yandex", value: "Yandex" },
            { label: "Ecosia", value: "Ecosia" },
            { label: "Ask", value: "Ask" },
            { label: "AOL", value: "AOL" },
            { label: "LetMeGoogleThatForYou", value: "LetMeGoogleThatForYou" },
        ],
    },
    customEngineURL: {
        description: "The URL of the Engine you wish to use",
        type: OptionType.STRING,
        placeholder: "",
    },
});

function formatSearchLink(input: string): string {
    const base = settings.store.customEngineURL || searchEngines[settings.store.defaultEngine] || searchEngines.Google;
    const queryURL = `${base}${encodeURIComponent(input)}`;
    if (settings.store.hyperlink && !settings.store.embed) {
        return `[${input}](<${queryURL}>)`;
    }
    if (settings.store.hyperlink) {
        return `[${input}](${queryURL})`;
    }
    if (!settings.store.embed) {
        return `<${queryURL}>`;
    }
    return queryURL;
}

definePlugin({
    name: "GoogleThat",
    description: "Adds a command to send a internet search link",
    authors: [Devs.Samwich, EquicordDevs.KrystalSkull],
    tags: ["Commands", "Utility"],
    settings,

    commands: [
        {
            name: "googlethat",
            description: "send a search engine link",
            options: [
                {
                    name: "input",
                    description: "The search query",
                    type: ApplicationCommandOptionType.STRING,
                    required: true,
                },
            ],
            execute: opts => ({
                content: formatSearchLink(findOption(opts, "input", "")),
            }),
        },
    ],
});
