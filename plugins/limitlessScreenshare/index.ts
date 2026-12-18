import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "limitless-screenshare";
const STYLE_CSS = `
.vc-limitlessScreenshare-settings-card {
    white-space: nowrap;
    text-wrap-mode: nowrap;
}
.vc-limitlessScreenshare-settings-preset-label {
    padding-left: 0.5em;
}
.vc-limitlessScreenshare-settings-flex-input > div:first-child > div > div > div {
    --custom-text-input-height: 2em;
    width: 5em;
}
`;

let removeStyle: (() => void) | null = null;

const MIN_FPS = 1;
const MIN_RESOLUTION = 3;

interface Preset {
    label: string;
    value: number;
}

const DEFAULT_RESOLUTIONS: Preset[] = [
    { label: "480p", value: 480 },
    { label: "720p", value: 720 },
    { label: "1080p", value: 1080 },
    { label: "1440p", value: 1440 },
    { label: "Source", value: 0 },
];

const DEFAULT_FPSS: Preset[] = [
    { label: "15fps", value: 15 },
    { label: "30fps", value: 30 },
    { label: "60fps", value: 60 },
];

let pendingFpsInput = "";
let pendingResInput = "";

function sortPresets(list: Preset[]): Preset[] {
    return [...list].sort((a, b) => (Number(!a.value) - Number(!b.value)) || (a.value - b.value));
}

function getPresets(isResolution: boolean): Preset[] {
    const raw = isResolution ? settings.store.resolutions : settings.store.fpss;
    return Array.isArray(raw) ? raw : (isResolution ? DEFAULT_RESOLUTIONS : DEFAULT_FPSS);
}

function setPresets(isResolution: boolean, next: Preset[]): void {
    const sorted = sortPresets(next);
    if (isResolution) settings.store.resolutions = sorted;
    else settings.store.fpss = sorted;
}

function renderPresetEditor(isResolution: boolean): Equicord.UiNode {
    const list = getPresets(isResolution);
    const prefix = isResolution ? "res" : "fps";
    const pending = isResolution ? pendingResInput : pendingFpsInput;
    const min = isResolution ? MIN_RESOLUTION : MIN_FPS;
    const suffix = isResolution ? "p" : "fps";

    const rows: Equicord.UiNode[] = list.map((preset, index) => ({
        type: "row",
        gap: 6,
        children: [
            { type: "text", text: preset.label, size: 13, weight: 600 },
            {
                type: "button",
                id: `ls-del-${prefix}-${index}`,
                label: "Delete",
                tooltip: `Remove ${preset.label}`,
                icon: "icons/Trash.svg",
                variant: "danger_secondary",
                size: "small",
                disabled: preset.label === "Source",
                action: `del:${index}`,
            },
        ],
    }));

    rows.push({
        type: "row",
        gap: 6,
        children: [
            {
                type: "input",
                id: `ls-input-${prefix}`,
                value: pending,
                placeholder: `Add ${suffix} (>= ${min})`,
                action: "input",
            },
            {
                type: "button",
                id: `ls-add-${prefix}`,
                label: "Add",
                tooltip: `Add custom ${isResolution ? "resolution" : "FPS"} preset`,
                icon: "icons/PlusSmall.svg",
                variant: "primary",
                size: "small",
                action: "add",
            },
        ],
    });

    return {
        type: "stack",
        gap: 6,
        children: rows,
    };
}

function handlePresetAction(isResolution: boolean, action: string, value?: string): void {
    const min = isResolution ? MIN_RESOLUTION : MIN_FPS;
    const suffix = isResolution ? "p" : "fps";

    if (action === "input") {
        const cleaned = (value ?? "").replace(/\D/g, "");
        if (isResolution) pendingResInput = cleaned;
        else pendingFpsInput = cleaned;
        return;
    }

    if (action === "add") {
        const raw = isResolution ? pendingResInput : pendingFpsInput;
        const parsed = parseInt(raw, 10);
        if (!Number.isFinite(parsed) || parsed < min) {
            showToast?.(`Value must be >= ${min}${suffix}`, "warning");
            return;
        }
        const list = getPresets(isResolution);
        if (list.some(p => p.value === parsed)) {
            showToast?.(`Preset ${parsed}${suffix} already exists.`, "info");
            return;
        }
        setPresets(isResolution, [...list, { label: `${parsed}${suffix}`, value: parsed }]);
        if (isResolution) pendingResInput = "";
        else pendingFpsInput = "";
        return;
    }

    if (action.startsWith("del:")) {
        const index = parseInt(action.slice(4), 10);
        const list = getPresets(isResolution);
        if (index >= 0 && index < list.length && list[index].label !== "Source") {
            setPresets(isResolution, list.filter((_, i) => i !== index));
        }
    }
}

const settings = definePluginSettings({
    maxFPS: {
        description: "Max FPS for the range slider",
        default: 120,
        type: OptionType.NUMBER,
        isValid: (value: number) => value >= MIN_FPS,
    },
    fpsComponent: {
        type: OptionType.COMPONENT,
        description: "FPS presets",
        render: () => renderPresetEditor(false),
        onAction: (action, value) => handlePresetAction(false, action, value),
    },
    maxResolution: {
        description: "Max Resolution for the range slider",
        default: 1080,
        type: OptionType.NUMBER,
        isValid: (value: number): boolean | string => {
            if (value < MIN_RESOLUTION) return `Max resolution cannot be lower than ${MIN_RESOLUTION}`;
            if (value % (settings.store.roundResolution ? 10 : 1) !== 0) return "Max resolution must end with 0 if Round Resolution is on";
            return true;
        },
    },
    resolutionComponent: {
        type: OptionType.COMPONENT,
        description: "Resolution presets",
        render: () => renderPresetEditor(true),
        onAction: (action, value) => handlePresetAction(true, action, value),
    },
    roundResolution: {
        description: "Round resolution to the nearest 10p",
        default: false,
        type: OptionType.BOOLEAN,
        onChange(enabled: boolean) {
            if (enabled && settings.store.maxResolution % 10 !== 0) {
                settings.store.maxResolution = Math.max(10, Math.round(settings.store.maxResolution / 10) * 10);
                showToast?.("Rounded Max Resolution to the nearest 10p", "info");
            }
        },
    },
    resolutions: {
        type: OptionType.CUSTOM,
        description: "",
        hidden: true,
        default: DEFAULT_RESOLUTIONS,
    },
    fpss: {
        type: OptionType.CUSTOM,
        description: "",
        hidden: true,
        default: DEFAULT_FPSS,
    },
});

definePlugin({
    name: "LimitlessScreenshare",
    description: "Adds a slider for screenshare resolution and fps.",
    tags: ["Utility", "Voice"],
    authors: [EquicordDevs.KawaiianPizza],
    settings,
    start() {
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },
    stop() {
        removeStyle?.();
        removeStyle = null;
        pendingFpsInput = "";
        pendingResInput = "";
    },
});
