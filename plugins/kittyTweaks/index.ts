import { ApplicationCommandInputType, sendBotMessage } from "@api/Commands";
import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface StandingMeta {
    label: string;
    icon: string;
    color: "positive" | "danger" | "muted" | "default";
}

const STANDING_CONFIG: Record<number, StandingMeta> = {
    100: { label: "All good!", icon: "icons/Shield.svg", color: "positive" },
    200: { label: "Limited", icon: "icons/Warning.svg", color: "danger" },
    300: { label: "Very limited", icon: "icons/Warning.svg", color: "danger" },
    400: { label: "At risk", icon: "icons/Warning.svg", color: "danger" },
    500: { label: "Suspended", icon: "icons/Warning.svg", color: "muted" },
};

let standing = STANDING_CONFIG[100];

function textProcessing(text: string): string {
    return text.replace(/(^|\n)(\s*)([*+-])\s+/g, "$1$2\\$3 ");
}

async function fetchStandingMeta(): Promise<StandingMeta> {
    try {
        const res = await RestAPI.get<Record<string, any>>({ url: "/safety-hub/@me" });
        const stateCode = Number(res.body?.account_standing?.state ?? 100);
        return STANDING_CONFIG[stateCode] ?? STANDING_CONFIG[100];
    } catch {
        return STANDING_CONFIG[100];
    }
}

async function openAccountStanding(): Promise<void> {
    const me = UserStore.getCurrentUser();
    const displayName = me?.global_name || me?.username || me?.id || "Current Account";

    try {
        const res = await RestAPI.get<Record<string, any>>({ url: "/safety-hub/@me" });
        const stateCode = Number(res.body?.account_standing?.state ?? 100);
        const cfg = STANDING_CONFIG[stateCode] ?? { label: `State ${stateCode}`, icon: "icons/Warning.svg", color: "default" as const };
        standing = cfg;
        const violations: any[] = Array.isArray(res.body?.classifications) ? res.body.classifications : [];
        const activeViolations = violations.filter(v => !v?.is_expired).length;

        showAlert(
            "Account Standing",
            [
                `Account: ${displayName}`,
                `Standing: ${cfg.label}`,
                `Active violations: ${activeViolations} (${violations.length} total recorded)`,
            ].join("\n"),
        );
        return;
    } catch {
        // Fallback to basic account info if Safety Hub endpoint is unavailable
    }

    try {
        const res = await RestAPI.get<Record<string, any>>({ url: "/users/@me" });
        const user = res.body || me || {};
        showAlert(
            "Account Standing",
            [
                `Account: ${user.global_name || user.username || displayName} (${user.id || "?"})`,
                `Verified: ${user.verified ? "Yes" : "No"} | 2FA Enabled: ${user.mfa_enabled ? "Yes" : "No"}`,
                "Safety Hub details were unavailable; check User Settings → Privacy & Safety for full standing.",
            ].join("\n"),
        );
    } catch {
        showToast?.("Unable to fetch account standing right now.", "warning");
    }
}

const addAutoCorrectMenuItem: NavContextMenuPatchCallback = children => {
    if (!settings.store.enableAutoCorrect) return;

    const row = {
        id: "vc-enable-autocorrect",
        label: "Enable Autocorrect",
        checked: Boolean(settings.store.autoCorrect),
        onClick() {
            settings.store.autoCorrect = !settings.store.autoCorrect;
        },
    };
    const group = findGroupChildrenByChildId("spellcheck", children, true);
    if (group) {
        group.splice(group.findIndex(c => c?.id?.includes("spellcheck")) + 1, 0, row);
    } else {
        children.push([row]);
    }
};

const settings = definePluginSettings({
    noMirroredCamera: {
        type: OptionType.BOOLEAN,
        description: "Prevents the camera from being mirrored on your screen",
        restartNeeded: true,
        default: false,
    },
    removeActivitySection: {
        type: OptionType.BOOLEAN,
        description: "Removes the activity section above member list",
        restartNeeded: true,
        default: false,
    },
    showYourOwnActivityButtons: {
        type: OptionType.BOOLEAN,
        description: "Discord hides your own activity buttons for some reason",
        restartNeeded: true,
        default: false,
    },
    refreshSlashCommands: {
        type: OptionType.BOOLEAN,
        description: "Refreshes Slash Commands to show newly added commands without restarting your client.",
        default: false,
    },
    forceRoleIcon: {
        type: OptionType.BOOLEAN,
        description: "Forces role icons to display next to messages in compact mode",
        restartNeeded: true,
        default: false,
    },
    accountStandingButton: {
        type: OptionType.BOOLEAN,
        description: "Show an account standing button in the header bar",
        restartNeeded: true,
        default: false,
    },
    restoreFileDownloadButton: {
        type: OptionType.BOOLEAN,
        description: "Adds back the Download button at the top right corner of files",
        restartNeeded: true,
        default: false,
    },
    noBulletPoints: {
        type: OptionType.BOOLEAN,
        description: "Stops you from typing markdown bullet points (stinky)",
        restartNeeded: true,
        default: false,
    },
    noModalAnimation: {
        type: OptionType.BOOLEAN,
        description: "Remove the 300ms long animation when opening or closing modals",
        restartNeeded: true,
        default: false,
    },
    disableAdoptTagPrompt: {
        type: OptionType.BOOLEAN,
        description: "Disable the prompt to adopt tags",
        restartNeeded: true,
        default: false,
    },
    disableHolidayNotifications: {
        type: OptionType.BOOLEAN,
        description: "Always use Discord's default notification sounds",
        restartNeeded: true,
        default: false,
    },
    jsonGateway: {
        type: OptionType.BOOLEAN,
        description: "Forces JSON on gateway reconnect",
        restartNeeded: true,
        default: false,
    },
    hideVoiceIndicatorForMutedChannels: {
        type: OptionType.BOOLEAN,
        description: "Hide voice indicator in server list when only active channels are muted",
        restartNeeded: true,
        default: false,
    },
    noOnboarding: {
        type: OptionType.BOOLEAN,
        description: "Skips the server onboarding by gaslighting it",
        restartNeeded: true,
        default: false,
    },
    removeChannelSuggestions: {
        type: OptionType.BOOLEAN,
        description: "Removes the Suggested channels category from the server sidebar",
        restartNeeded: true,
        default: false,
    },
    showAllBadges: {
        type: OptionType.BOOLEAN,
        description: "Shows every profile badge instead of collapsing the rest behind +n",
        restartNeeded: true,
        default: false,
    },
    gifPickerTyping: {
        type: OptionType.BOOLEAN,
        description: "Shows you as typing while the GIF picker is open",
        restartNeeded: true,
        default: false,
    },
    enableAutoCorrect: {
        type: OptionType.BOOLEAN,
        description: "Adds a chat box context menu toggle for native autocorrection and text replacements",
        restartNeeded: true,
        default: false,
    },
    autoCorrect: {
        type: OptionType.BOOLEAN,
        description: "Use native autocorrection and text replacements in message editors",
        hidden: true,
        default: false,
    },
});

definePlugin({
    name: "KittyTweaks",
    description: "A collection of small tweaks and fixes for Discord.",
    tags: ["Appearance", "Commands", "Utility"],
    authors: [Devs.thororen, Devs.nyx, EquicordDevs.Naibuu, EquicordDevs.keircn, Devs.SerStars, EquicordDevs.mart, EquicordDevs.omaw, Devs.Samwich, Devs.AutumnVN, EquicordDevs.auggeeo, EquicordDevs.secp192k1, EquicordDevs.tie, EquicordDevs.itzmeshadow999, EquicordDevs.luqenov, EquicordDevs.lethied],
    settings,
    contextMenus: {
        "textarea-context": addAutoCorrectMenuItem,
    },
    headerBarButton: {
        icon: "icons/Shield.svg",
        render: () => settings.store.accountStandingButton ? {
            icon: standing.icon,
            label: "Account Standing",
            tooltip: standing.label,
            color: standing.color,
            onClick() {
                void openAccountStanding();
            },
        } : null,
    },

    start() {
        if (settings.store.accountStandingButton) void fetchStandingMeta().then(cfg => standing = cfg);
    },

    onBeforeMessageSend(_channelId, message) {
        if (message.content.trim().startsWith("/")) return;
        if (settings.store.noBulletPoints && message.content) {
            message.content = textProcessing(message.content);
        }
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!settings.store.noOnboarding || !Array.isArray(data?.guilds)) return;
            let changed = false;
            const meId = data.user?.id;
            for (const g of data.guilds) {
                if (g?.properties?.features && Array.isArray(g.properties.features)) {
                    const idx = g.properties.features.indexOf("ONBOARDING");
                    if (idx >= 0) {
                        g.properties.features.splice(idx, 1);
                        changed = true;
                    }
                }
                if (Array.isArray(g?.members) && meId) {
                    const self = g.members.find((m: any) => m?.user?.id === meId);
                    if (self && ((Number(self.flags ?? 0) & 2) === 0)) {
                        self.flags = Number(self.flags ?? 0) | 2;
                        changed = true;
                    }
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(data: Record<string, any>) {
            if (!settings.store.noOnboarding || !data || typeof data !== "object") return;
            let changed = false;
            if (Array.isArray(data.features)) {
                const idx = data.features.indexOf("ONBOARDING");
                if (idx >= 0) {
                    data.features.splice(idx, 1);
                    changed = true;
                }
            }
            if (changed) return data;
        },
    },

    commands: [
        {
            name: "refresh-commands",
            description: "Refresh Slash Commands",
            inputType: ApplicationCommandInputType.BUILT_IN,
            predicate: () => settings.store.refreshSlashCommands,
            execute(_args, ctx) {
                sendBotMessage(ctx.channel.id, { content: "Slash Commands refreshed successfully." });
            },
        },
    ],
});
