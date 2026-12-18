import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { ChannelStore } from "@api/Stores";
import { DISCORD_URL, SITE_URL } from "@utils/branding";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction, showAlert } from "@utils/modal";
import { getDebugInfo, openExternal } from "@utils/native";
import definePlugin from "@utils/types";

const GUILD_ID = "1173279886065029291";
const EQUIBOT_USER_ID = "1243063117852835941";
const VC_SUPPORT_CHANNEL_IDS = new Set(["1026515880080842772", "1345457031426871417"]);
const MAX_ACCESSORIES = 40;

let dismissedVcWarning = false;
const accessoryCleanups: (() => void)[] = [];

function extractPluginLinks(msg: Record<string, any>): { name: string; url: string; description?: string; }[] {
    const found: { name: string; url: string; description?: string; }[] = [];
    const seen = new Set<string>();

    const pushUrl = (rawUrl: unknown, description?: string) => {
        if (typeof rawUrl !== "string") return;
        if (!rawUrl.startsWith(`${SITE_URL}/plugins/`)) return;
        const parsed = URL.parse(rawUrl);
        const pluginName = parsed?.pathname.split("/")[2];
        if (!pluginName) return;
        const key = pluginName.toLowerCase();
        if (seen.has(key)) return;
        seen.add(key);
        found.push({ name: pluginName, url: rawUrl, description });
    };

    if (Array.isArray(msg.embeds)) {
        for (const embed of msg.embeds) {
            pushUrl(embed?.url, typeof embed?.description === "string" ? embed.description : undefined);
        }
    }

    const firstComponents = Array.isArray(msg.components?.[0]?.components) ? msg.components[0].components : [];
    if (msg.author?.id === EQUIBOT_USER_ID && firstComponents.length >= 4) {
        const description = typeof firstComponents[1]?.content === "string" ? firstComponents[1].content : undefined;
        const nested = firstComponents.find((c: any) => Array.isArray(c?.components))?.components?.[0];
        pushUrl(nested?.url, description);
    }

    return found;
}

function registerMessageAccessory(messageId: string, id: string, meta: Equicord.UiSlotMeta): void {
    const cleanup = addMessageAccessoryButton(id, meta, messageId);
    accessoryCleanups.push(cleanup);
    while (accessoryCleanups.length > MAX_ACCESSORIES) {
        accessoryCleanups.shift()?.();
    }
}

definePlugin({
    name: "KittycordHelper",
    description: "Used to provide support and fix discord caused crashes.",
    tags: ["Utility"],
    authors: [Devs.thororen, Devs.nyx, EquicordDevs.Naibuu],
    required: true,

    stop() {
        dismissedVcWarning = false;
        while (accessoryCleanups.length) accessoryCleanups.pop()?.();
    },

    gateway: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (!msg?.id || !msg?.channel_id) return;
            const guildId = msg.guild_id || ChannelStore.getChannel(msg.channel_id)?.guild_id;
            if (guildId !== GUILD_ID) return;

            const debug = getDebugInfo?.();
            const enabledSet = new Set((debug?.enabledPlugins ?? []).map(p => p.toLowerCase()));

            // Upstream PluginButtons: messages in Equicord guild starting with "enable"/"disable" mentioning `PluginName`
            const contentLower = typeof msg.content === "string" ? msg.content.toLowerCase() : "";
            const startsWithEnable = contentLower.startsWith("enable");
            const startsWithDisable = contentLower.startsWith("disable");
            if (startsWithEnable || startsWithDisable) {
                const backtickWords = (msg.content.match(/`\w+`/g) ?? []).map((w: string) => w.slice(1, -1));
                const knownPlugins = debug?.enabledPlugins ?? [];
                const matchedName = backtickWords
                    .slice()
                    .sort((a: string, b: string) => b.length - a.length)[0];
                if (matchedName && !matchedName.endsWith("API") && matchedName.toLowerCase() !== "kittycordhelper") {
                    const actualName = knownPlugins.find(p => p.toLowerCase() === matchedName.toLowerCase()) ?? matchedName;
                    const isEnabled = enabledSet.has(actualName.toLowerCase());
                    const actionable = (startsWithDisable && isEnabled) || (startsWithEnable && !isEnabled);
                    const label = actionable
                        ? `${isEnabled ? "Disable" : "Enable"} ${actualName}`
                        : `${actualName} is already ${isEnabled ? "enabled" : "disabled"}`;
                    registerMessageAccessory(msg.id, `vc-plugin-toggle-${msg.id}-${actualName.toLowerCase()}`, {
                        icon: isEnabled ? "icons/PuzzlePieceMinus.svg" : "icons/PuzzlePiecePlus.svg",
                        label,
                        disabled: !actionable,
                        color: !actionable ? "muted" : (isEnabled ? "danger" : "positive"),
                        onClick() {
                            if (!actionable) return;
                            showAlert(
                                label,
                                `Open Kittycord Settings → Plugins and toggle "${actualName}" to ${isEnabled ? "disable" : "enable"} it.`,
                            );
                        },
                    });
                }
            }

            const links = extractPluginLinks(msg);
            if (!links.length) return;

            for (const plugin of links) {
                const isEnabled = enabledSet.has(plugin.name.toLowerCase());
                registerMessageAccessory(msg.id, `equicord-plugin-card-${msg.id}-${plugin.name.toLowerCase()}`, {
                    icon: "icons/PuzzlePiece.svg",
                    label: `${plugin.name}${debug ? (isEnabled ? " (Enabled)" : " (Disabled)") : ""}`,
                    tooltip: plugin.description || `Open ${plugin.name} on docs`,
                    color: isEnabled ? "positive" : "brand",
                    onClick() {
                        confirmAction({
                            title: `Plugin — ${plugin.name}`,
                            body: [
                                plugin.description || "Kittycord plugin reference.",
                                debug ? `Status: ${isEnabled ? "Enabled" : "Disabled"}` : "",
                                plugin.url,
                            ].filter(Boolean).join("\n\n"),
                            confirmText: "Open Plugin Page",
                            onConfirm() {
                                openExternal?.(plugin.url);
                            },
                        });
                    },
                });
            }
        },
    },

    onBeforeMessageSend(channelId) {
        if (!dismissedVcWarning && VC_SUPPORT_CHANNEL_IDS.has(channelId)) {
            dismissedVcWarning = true;
            confirmAction({
                title: "Kittycord Support Channel Warning",
                body: "Before asking for help. Check updates and if this issue is actually caused by Kittycord!",
                confirmText: "Kittycord Support",
                onConfirm() {
                    openExternal?.(DISCORD_URL);
                },
            });
        }
    },
});
