import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

let guardedCount = 0;

definePlugin({
    name: "SearchFix",
    description: 'Fixes the annoying "We dropped the magnifying glass!" error.',
    tags: ["Utility"],
    authors: [EquicordDevs.Jaxx],

    stop() {
        guardedCount = 0;
    },

    onBeforeRestRequest(req) {
        if (!req.url.includes("/messages/search")) return;

        if (req.method === "GET") {
            const m = req.url.match(/[?&]offset=(\d+)/);
            if (!m) return;
            const offset = Number(m[1]);
            if (Number.isFinite(offset) && offset > 5000) {
                guardedCount++;
                showToast?.(
                    "SearchFix: blocked offset > 5000 to avoid Discord's magnifying-glass error. Flip sort order (Old/New) to browse older results.",
                    "info",
                );
                return { cancel: true };
            }
            return;
        }

        if (req.body && typeof req.body === "object" && typeof req.body.offset === "number" && req.body.offset > 5000) {
            req.body.sort_order = req.body.sort_order === "asc" ? "desc" : "asc";
            req.body.offset = 0;
            guardedCount++;
        }
    },
});
