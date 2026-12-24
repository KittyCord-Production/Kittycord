import * as DataStore from "@api/DataStore";
import { addProfileSection, updateProfileSection } from "@api/ProfileSections";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import { showAlert } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const LEGACY_LOCAL_KEY = "ProfileSets_presets";
const LEGACY_PRESETS_KEY = "ProfileDataset";
const MAIN_PRESETS_KEY = "ProfilePresets_v2_Main";
const SERVER_PRESETS_KEY = "ProfilePresets_v2_Server";
const STYLE_ID = "profile-sets";

const STYLE_CSS = `.vc-profile-presets-section {
    margin-bottom: 20px;
    max-width: 660px;
    width: 100%;
}
.vc-profile-presets-list-container {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 12px;
    padding: 12px;
    background-color: var(--background-secondary);
    border-radius: 8px;
    border: 2px solid var(--background-modifier-accent);
}
.vc-profile-presets-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 10px 12px;
    background-color: var(--background-primary);
    border-radius: 6px;
    cursor: pointer;
}
.vc-profile-presets-avatar {
    border-radius: 50%;
    border: 2px solid var(--background-tertiary);
    flex-shrink: 0;
}`;

type PresetSection = "main" | "server";

interface CustomStatusData {
    text?: string;
    emojiId?: string;
    emojiName?: string;
    expiresAtMs?: string;
}

interface ProfilePreset {
    name: string;
    timestamp: number;
    avatarDataUrl?: string | null;
    bannerDataUrl?: string | null;
    bio?: string | null;
    accentColor?: number | null;
    themeColors?: number[] | null;
    globalName?: string | null;
    pronouns?: string | null;
    avatarDecoration?: { asset: string; skuId: string; label?: string; type?: number } | null;
    profileEffect?: { skuId: string; title?: string; [key: string]: unknown } | null;
    nameplate?: { skuId: string; asset?: string; label?: string; palette?: string; type?: number } | null;
    primaryGuildId?: string | null;
    customStatus?: CustomStatusData | null;
    displayNameStyles?: { fontId?: number; effectId?: number; font_id?: number; effect_id?: number; colors?: number[] } | null;
    // Legacy snake_case compatibility
    global_name?: string | null;
    accent_color?: number | null;
    theme_colors?: number[] | null;
    avatar_url?: string | null;
    banner_url?: string | null;
}

let activeSection: PresetSection = "main";
let mainPresets: ProfilePreset[] = [];
let serverPresets: ProfilePreset[] = [];
let running = false;
let removeProfileSection: (() => void) | undefined;
let removeStyle: (() => void) | undefined;

const settings = definePluginSettings({
    avatarSize: {
        type: OptionType.SLIDER,
        description: "Avatar size in preset list.",
        markers: [56, 64, 72, 80, 88, 96],
        stickToMarkers: true,
        default: 56,
    },
});

function getUserId(): string {
    return String(UserStore.getCurrentUser()?.id ?? "default");
}

function getPresetsKey(section: PresetSection, userId = getUserId()): string {
    return `${section === "main" ? MAIN_PRESETS_KEY : SERVER_PRESETS_KEY}:${userId}`;
}

function getPresets(section: PresetSection = activeSection): ProfilePreset[] {
    return section === "server" ? serverPresets : mainPresets;
}

function setPresets(next: ProfilePreset[], section: PresetSection = activeSection): void {
    if (section === "server") serverPresets = next;
    else mainPresets = next;
}

function normalizePreset(raw: any): ProfilePreset | null {
    if (!raw || typeof raw !== "object" || typeof raw.name !== "string" || !raw.name.trim()) return null;
    const timestamp = typeof raw.timestamp === "number" && Number.isFinite(raw.timestamp) ? raw.timestamp : Date.now();
    const globalName = raw.globalName !== undefined ? raw.globalName : raw.global_name;
    const accentColor = raw.accentColor !== undefined ? raw.accentColor : raw.accent_color;
    const themeColors = raw.themeColors !== undefined ? raw.themeColors : raw.theme_colors;
    const avatarDataUrl = raw.avatarDataUrl !== undefined ? raw.avatarDataUrl : raw.avatar_url;
    const bannerDataUrl = raw.bannerDataUrl !== undefined ? raw.bannerDataUrl : raw.banner_url;
    return {
        ...raw,
        name: raw.name.trim(),
        timestamp,
        globalName,
        accentColor,
        themeColors,
        avatarDataUrl,
        bannerDataUrl,
    };
}

async function loadSectionPresets(section: PresetSection): Promise<void> {
    const userId = getUserId();
    const key = getPresetsKey(section, userId);
    const stored = await DataStore.get<any[]>(key);
    if (Array.isArray(stored)) {
        setPresets(stored.map(normalizePreset).filter((p): p is ProfilePreset => p !== null), section);
        return;
    }

    if (section === "main") {
        const legacyCandidates = [
            await DataStore.get<any[]>(LEGACY_LOCAL_KEY),
            await DataStore.get<any[]>(`${LEGACY_PRESETS_KEY}:${userId}:main`),
            await DataStore.get<any[]>(LEGACY_PRESETS_KEY),
        ];
        const found = legacyCandidates.find(c => Array.isArray(c) && c.length > 0);
        if (found) {
            const migrated = found.map(normalizePreset).filter((p): p is ProfilePreset => p !== null);
            setPresets(migrated, "main");
            await DataStore.set(key, migrated);
            return;
        }
    }
    setPresets([], section);
}

function syncProfileSection(): void {
    if (!running) return;
    const total = mainPresets.length + serverPresets.length;
    const meta = {
        label: total ? `Profile Sets (${total})` : "Profile Sets",
        icon: "icons/UserSquare.svg",
        tooltip: `Saved profile presets (Main: ${mainPresets.length}, Server: ${serverPresets.length})`,
        color: "default" as const,
        avatarSize: settings.store.avatarSize,
    };
    if (!removeProfileSection) {
        removeProfileSection = addProfileSection("profile-sets", {
            ...meta,
            onClick: () => {
                const list = getPresets();
                const lines = list.length
                    ? list.map((p, idx) => `${idx + 1}. ${p.name}${p.bio ? ` — ${p.bio.slice(0, 60)}` : ""}`).join("\n")
                    : `No ${activeSection} presets saved yet.`;
                showAlert(`Profile Sets — ${activeSection === "server" ? "Server" : "Main"} (${list.length})`, lines);
            },
        });
    } else {
        updateProfileSection("profile-sets", meta);
    }
}

definePlugin({
    name: "ProfileSets",
    description: "Allows you to save and load different profile presets.",
    tags: ["Appearance", "Customisation", "Utility"],
    authors: [EquicordDevs.omaw, EquicordDevs.justjxke],
    settings,

    async start() {
        running = true;
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
        await Promise.all([loadSectionPresets("main"), loadSectionPresets("server")]);
        if (!running) return;
        syncProfileSection();
    },

    stop() {
        running = false;
        removeStyle?.();
        removeStyle = undefined;
        removeProfileSection?.();
        removeProfileSection = undefined;
    },

    gateway: {
        READY() {
            void Promise.all([loadSectionPresets("main"), loadSectionPresets("server")]).then(() => {
                if (running) syncProfileSection();
            });
        },
    },
});
