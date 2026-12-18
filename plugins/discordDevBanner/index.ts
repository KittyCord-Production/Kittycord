import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs, EquicordDevs } from "@utils/constants";
import { getDebugInfo, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const FMT_KEY = "format";
const DEFAULT_FMT = "{kittycordIcon} Kittycord {kittycordVersion} ({kittycordHash})";

let formatError: string | null = null;

function formatBanner(template: string): string {
    const info = getDebugInfo?.();
    const shortHash = info?.gitHash ? info.gitHash.slice(0, 9) : "unknown";
    return template
        .replace(/\{discordIcon\}/g, "◈")
        .replace(/\{devbannerIcon\}/g, "⚙")
        .replace(/\{kittycordIcon\}/g, "◆")
        .replace(/\{clientIcon\}/g, "▣")
        .replace(/\{electronIcon\}/g, "⚛")
        .replace(/\{chromiumIcon\}/g, "◎")
        .replace(/\{buildChannel\}/g, "Phoenix")
        .replace(/\{buildNumber\}/g, info?.equicordVersion || "dev")
        .replace(/\{buildHash\}/g, shortHash)
        .replace(/\{kittycordName\}/g, "Kittycord")
        .replace(/\{kittycordVersion\}/g, info?.equicordVersion || "dev")
        .replace(/\{kittycordHash\}/g, shortHash)
        .replace(/\{kittycordPlatform\}/g, info ? `${info.os}/${info.arch}` : "Phoenix")
        .replace(/\{clientName\}/g, "Discord Phoenix")
        .replace(/\{clientVersion\}/g, info?.equicordVersion || "dev")
        .replace(/\{electronVersion\}/g, "N/A (GPUI)")
        .replace(/\{chromiumVersion\}/g, "N/A (GPUI)")
        .replace(/\{os\}/g, info?.os || "unknown")
        .replace(/\{arch\}/g, info?.arch || "unknown")
        .replace(/\\n|\{newline\}/g, "\n");
}

const settings = definePluginSettings({
    format: {
        type: OptionType.COMPONENT,
        description: "Developer banner format template",
        restartNeeded: true,
        render(): Equicord.UiNode {
            const current = Storage.get<string>(FMT_KEY, DEFAULT_FMT);
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "card",
                        gap: 4,
                        padding: 10,
                        bordered: true,
                        children: [
                            { type: "heading", title: "Preview" },
                            { type: "text", text: formatBanner(current), color: "text" },
                        ],
                    },
                    {
                        type: "input",
                        id: "dev-banner-fmt",
                        value: current,
                        placeholder: DEFAULT_FMT,
                        action: "set-format",
                    },
                    ...(formatError
                        ? [{
                            type: "notice" as const,
                            icon: "icons/CircleError.svg",
                            color: "danger" as const,
                            text: formatError,
                        }]
                        : []),
                    {
                        type: "text",
                        text: "Variables: {discordIcon} {devbannerIcon} {buildChannel} {buildNumber} {buildHash} {kittycordIcon} {kittycordName} {kittycordVersion} {kittycordHash} {kittycordPlatform} {clientIcon} {clientName} {clientVersion} {electronIcon} {electronVersion} {chromiumIcon} {chromiumVersion} {os} {arch} {newline}",
                        color: "muted",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-format" && typeof value === "string") {
                const next = value.trim();
                if (!next) {
                    formatError = "Format cannot be empty.";
                    showToast?.("Format cannot be empty.", "warning");
                    return;
                }
                formatError = null;
                Storage.set(FMT_KEY, next);
            }
        },
    },
});

definePlugin({
    name: "DiscordDevBanner",
    description: "Enables the Discord developer banner, in which displays the build-ID",
    tags: ["Appearance", "Console", "Developers"],
    authors: [EquicordDevs.KrystalSkull, Devs.thororen],
    settings,

    stop() {
        formatError = null;
    },
});
