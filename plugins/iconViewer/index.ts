import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin from "@utils/types";

let search = "";

definePlugin({
    name: "IconViewer",
    description: "Adds a new tab to settings to preview all icons.",
    tags: ["Developers"],
    authors: [Devs.iamme],
    settingsAboutComponent() {
        return {
            type: "stack", gap: 6, children: [
                { type: "heading", title: "Features" },
                { type: "text", text: "Preview icons" },
                { type: "heading", title: "Special thanks" },
                { type: "text", text: "krystalskullofficial._.\ndavr1\nsuffocate" },
            ],
        };
    },
    toolboxActions: {
        "Open Icons Tab": () => equicord.openSettingsTab(),
    },
    settingsTab: {
        render() {
            const icons = equicord.iconNames();
            const words = search.toLowerCase().trim().split(/\s+/);
            const matches = icons.filter(icon => {
                const name = icon.replace(/^icons\//, "").replace(/\.svg$/, "").toLowerCase();
                return words.every(word => name.includes(word));
            });
            return {
                type: "stack", gap: 16, children: [
                    { type: "input", id: "icon-search", placeholder: "Search " + icons.length + " icons...", value: search, action: "search" },
                    { type: "icon_grid", icons: matches },
                ],
            };
        },
        onAction(action, value) {
            if (action === "search") search = value ?? "";
            else if (equicord.iconNames().includes(action)) {
                openModal({
                    title: action.replace(/^icons\//, "").replace(/\.svg$/, ""),
                    size: "md",
                    body: {
                        type: "row", gap: 12, align: "center",
                        children: [64, 12, 16, 20, 24, 32].map(size => ({ type: "icon", icon: action, size })),
                    },
                });
            }
        },
    },
});
