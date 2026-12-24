import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "SearchFix",
    description: 'Fixes the annoying "We dropped the magnifying glass!" error.',
    tags: ["Utility"],
    settingsAboutComponent: () => ({
        type: "stack",
        children: [
            { type: "text", text: "This fix isn't perfect, so you may have to reload the search bar to fix issues.", weight: 700 },
            { type: "text", text: "Discord only allows a max offset of 5000 (this is what causes the magnifying glass error). This means that you can only see precisely 5000 messages into the past, and 5000 messages into the future (when sorting by old). This plugin just jumps to the opposite sorting method to try get around Discord's restriction, but if there is a large search result, and you try to view a message that is unobtainable with both methods of sorting, the plugin will simply show offset 0 (either newest or oldest message depending on the sorting method)." },
        ],
    }),
    authors: [EquicordDevs.Jaxx],

    onBeforeRestRequest(req) {
        if (!req.url.includes("/messages/search")) return;

        if (req.method === "GET") {
            const m = req.url.match(/[?&]offset=(\d+)/);
            if (m && Number(m[1]) > 5000) return { cancel: true };
            return;
        }

        if (req.body && typeof req.body === "object" && typeof req.body.offset === "number" && req.body.offset > 5000) {
            req.body.sort_order = req.body.sort_order === "asc" ? "desc" : "asc";
            req.body.offset = 0;
        }
    },
});
