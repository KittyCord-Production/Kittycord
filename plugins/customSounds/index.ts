import { playAudio } from "@api/AudioPlayer";
import * as DataStore from "@api/DataStore";
import { pickFiles, pickJson, saveJson } from "@api/Files";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { soundTypes } from "./sounds";

const AUDIO_STORE_KEY = "ScattrdCustomSounds";
const AUDIO_EXTENSIONS = ["mp3", "wav", "ogg", "m4a", "aac", "flac", "webm", "wma", "mp4"];
const AUDIO_MIME: Record<string, string> = { ogg: "audio/ogg", mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", mp4: "audio/mp4", flac: "audio/flac", aac: "audio/aac", webm: "audio/webm", wma: "audio/x-ms-wma" };

interface Override {
    enabled: boolean;
    selectedSound: string;
    volume: number;
    useFile: boolean;
    selectedFileId?: string;
}

interface StoredAudioFile {
    id: string;
    name: string;
    type: string;
    dataUri?: string;
}

const makeEmptyOverride = (): Override => ({ enabled: false, selectedSound: "default", volume: 100, useFile: false, selectedFileId: undefined });
let audioFiles: Record<string, StoredAudioFile> = {};
let searchQuery = "";
let previewPlayer: Equicord.AudioPlayer | undefined;

const capitalizeWords = (str: string): string =>
    str.replace(/_/g, " ").replace(/\b\w/g, c => c.toUpperCase());

function getOverride(id: string): Override {
    const stored = (settings.store as Record<string, any>)[id.replace(/-/g, "_")];
    if (!stored) return makeEmptyOverride();
    if (typeof stored === "object") return stored;
    try {
        return JSON.parse(stored);
    } catch {
        return makeEmptyOverride();
    }
}

function setOverride(id: string, override: Override): void {
    (settings.store as Record<string, any>)[id.replace(/-/g, "_")] = JSON.stringify(override);
}

function resetOverrides(): void {
    for (const type of soundTypes) setOverride(type.id, makeEmptyOverride());
}

async function performAction(action: string, value?: string): Promise<void> {
    const [kind, id] = action.split(":");
    const override = id ? getOverride(id) : makeEmptyOverride();
    switch (kind) {
        case "search":
            searchQuery = value ?? "";
            break;
        case "enabled":
            override.enabled = value === "true";
            setOverride(id, override);
            break;
        case "source":
            if (value) override.selectedSound = value;
            setOverride(id, override);
            break;
        case "file":
            override.selectedFileId = value || undefined;
            setOverride(id, override);
            break;
        case "volume": {
            const volume = Number(value);
            if (!value?.trim() || !Number.isFinite(volume) || volume < 0 || volume > 100) return;
            override.volume = volume;
            setOverride(id, override);
            break;
        }
        case "upload": {
            try {
                const [file] = await pickFiles({ accept: ".mp3,.wav,.ogg,.m4a,.flac,.aac,.webm,.wma,.mp4" }) ?? [];
                if (!file) return;
                const fileExtension = file.name.split(".").pop()?.toLowerCase();
                if (!fileExtension || !AUDIO_EXTENSIONS.includes(fileExtension)) {
                    showToast?.("Invalid file type. Please upload an audio file.");
                    return;
                }
                showToast?.("Uploading file...");
                const fileId = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
                const type = AUDIO_MIME[fileExtension];
                let binary = "";
                for (let i = 0; i < file.bytes.length; i += 8192) binary += String.fromCharCode(...file.bytes.subarray(i, i + 8192));
                const all = (await DataStore.get<Record<string, StoredAudioFile>>(AUDIO_STORE_KEY)) ?? {};
                all[fileId] = { id: fileId, name: file.name, type, dataUri: `data:${type};base64,${btoa(binary)}` };
                await DataStore.set(AUDIO_STORE_KEY, all);
                audioFiles = all;
                override.selectedFileId = fileId;
                override.selectedSound = "custom";
                setOverride(id, override);
                showToast?.(`File uploaded successfully: ${file.name}`);
            } catch (error) {
                log.error("[CustomSounds] Error uploading file:", error);
                showToast?.(`Error uploading file: ${error}`);
            }
            break;
        }
        case "delete": {
            const fileId = override.selectedFileId;
            if (!fileId) return;
            const all = (await DataStore.get<Record<string, StoredAudioFile>>(AUDIO_STORE_KEY)) ?? {};
            delete all[fileId];
            await DataStore.set(AUDIO_STORE_KEY, all);
            audioFiles = all;
            override.selectedFileId = undefined;
            override.selectedSound = "default";
            setOverride(id, override);
            showToast?.("File deleted successfully");
            break;
        }
        case "preview": {
            previewPlayer?.stop();
            if (!override.enabled || override.selectedSound === "default") {
                previewPlayer = playAudio(id);
            } else if (override.selectedSound === "custom") {
                const dataUri = override.selectedFileId ? audioFiles[override.selectedFileId]?.dataUri : undefined;
                if (!dataUri?.startsWith("data:audio/")) {
                    showToast?.("No custom sound file available for preview");
                    return;
                }
                previewPlayer = playAudio(dataUri, { volume: override.volume });
            } else {
                previewPlayer = playAudio(override.selectedSound);
            }
            break;
        }
        case "stop":
            previewPlayer?.stop();
            break;
        case "import": {
            const contents = await pickJson();
            if (contents === null) return;
            try {
                resetOverrides();
                const imported = JSON.parse(contents);
                if (Array.isArray(imported.overrides)) {
                    for (const setting of imported.overrides) {
                        if (!setting.id) continue;
                        setOverride(setting.id, {
                            enabled: setting.enabled ?? false,
                            selectedSound: setting.selectedSound ?? "default",
                            selectedFileId: setting.selectedFileId ?? undefined,
                            volume: setting.volume ?? 100,
                            useFile: false,
                        });
                    }
                }
                showToast?.("Settings imported successfully!");
            } catch (error) {
                log.error("Error importing settings:", error);
                showToast?.("Error importing settings. Check console for details.");
            }
            break;
        }
        case "export": {
            const overrides = soundTypes.map(type => {
                const o = getOverride(type.id);
                return {
                    id: type.id,
                    enabled: o.enabled,
                    selectedSound: o.selectedSound,
                    selectedFileId: o.selectedFileId ?? undefined,
                    volume: o.volume,
                };
            }).filter(o => o.enabled || o.selectedSound !== "default");
            const payload = {
                overrides,
                __note: "Audio files are not included in exports and will need to be re-uploaded after import",
            };
            if (await saveJson("customSounds-settings.json", JSON.stringify(payload, null, 2))) {
                showToast?.(`Exported ${overrides.length} settings (audio files not included)`);
            }
            break;
        }
        case "debug": {
            log.info("[CustomSounds] === DEBUG INFO ===");
            log.info(`[CustomSounds] Stored files: ${Object.keys(audioFiles).length}`);
            let enabledCount = 0;
            for (const type of soundTypes) {
                const o = getOverride(type.id);
                log.info(`[CustomSounds] ${type.id}:`, { enabled: o.enabled, selectedSound: o.selectedSound, selectedFileId: o.selectedFileId, volume: o.volume });
                if (o.enabled) enabledCount++;
            }
            log.info(`[CustomSounds] Total enabled overrides: ${enabledCount}`);
            log.info("[CustomSounds] === END DEBUG ===");
            break;
        }
        case "reset":
            resetOverrides();
            showToast?.("All overrides reset successfully!");
            break;
    }
}

const soundSettings = Object.fromEntries(
    soundTypes.map(type => [
        // Setting names must be identifiers, so "ddr-down" is stored as "ddr_down".
        type.id.replace(/-/g, "_"),
        {
            type: OptionType.STRING,
            description: `Override for ${type.name}`,
            default: JSON.stringify(makeEmptyOverride()),
            hidden: true,
        },
    ]),
) as Record<string, { type: "string"; description: string; default: string; hidden: true; }>;

const settings = definePluginSettings({
    ...soundSettings,
    soundpack: {
        type: OptionType.SELECT,
        description: "Soundpack to use instead of the one set in Discord.",
        get options() {
            return [
                { label: "Discord Default", value: "", default: true },
                ...equicord.audio.soundpacks().map(value => ({ label: capitalizeWords(value), value })),
            ];
        },
    },
    overrides: {
        type: OptionType.COMPONENT,
        description: "",
        render(): Equicord.UiNode {
            const q = searchQuery.toLowerCase();
            const cards: Equicord.UiNode[] = soundTypes
                .filter(type => type.name.toLowerCase().includes(q) || type.id.toLowerCase().includes(q))
                .map(type => {
                    const override = getOverride(type.id);
                    const children: Equicord.UiNode[] = [
                        { type: "switch", id: `enabled:${type.id}`, label: type.name, value: override.enabled || false, action: `enabled:${type.id}` },
                    ];
                    if (override.enabled) {
                        children.push(
                            {
                                type: "row",
                                gap: 8,
                                children: [
                                    { type: "button", id: `preview:${type.id}`, label: "Preview", variant: "positive", action: `preview:${type.id}` },
                                    { type: "button", id: `stop:${type.id}`, label: "Stop", variant: "danger", action: `stop:${type.id}` },
                                ],
                            },
                            { type: "text", text: "Volume", weight: 600 },
                            { type: "slider", id: `volume:${type.id}`, value: override.volume, markers: [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100], stickToMarkers: false, action: `volume:${type.id}` },
                            { type: "text", text: "Sound Source", weight: 600 },
                            {
                                type: "select",
                                id: `source:${type.id}`,
                                value: override.selectedSound,
                                options: [
                                    { value: "default", label: "Default" },
                                    ...(type.seasonal?.map(id => ({ value: id, label: capitalizeWords(id) })) ?? []),
                                    { value: "custom", label: "Custom" },
                                ],
                                action: `source:${type.id}`,
                            },
                        );
                        if (override.selectedSound === "custom") {
                            children.push(
                                { type: "text", text: "Custom File", weight: 600 },
                                {
                                    type: "select",
                                    id: `file:${type.id}`,
                                    value: override.selectedFileId || "",
                                    options: [
                                        { value: "", label: "Select a file..." },
                                        ...Object.entries(audioFiles)
                                            .filter(([fileId, file]) => !!fileId && !!file?.name)
                                            .map(([fileId, file]) => ({ value: fileId, label: file.name })),
                                    ],
                                    action: `file:${type.id}`,
                                },
                            );
                            const controls: Equicord.UiNode[] = [{ type: "button", id: `upload:${type.id}`, label: "Upload New", variant: "primary", action: `upload:${type.id}` }];
                            if (override.selectedFileId && audioFiles[override.selectedFileId]) {
                                controls.push({ type: "button", id: `delete:${type.id}`, label: "Delete Selected File", variant: "danger", action: `delete:${type.id}` });
                            }
                            children.push({ type: "row", gap: 8, children: controls });
                        }
                    }
                    return { type: "card", gap: 8, children };
                });
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 8,
                        wrap: true,
                        children: [
                            { type: "button", id: "import", label: "Import", variant: "primary", action: "import" },
                            { type: "button", id: "export", label: "Export", variant: "secondary", action: "export" },
                            { type: "button", id: "reset", label: "Reset All", variant: "danger", action: "reset" },
                            { type: "button", id: "debug", label: "Debug", variant: "secondary", action: "debug" },
                        ],
                    },
                    { type: "heading", title: "Search Sounds" },
                    { type: "input", id: "search", value: searchQuery, placeholder: "Search by name or ID", action: "search" },
                    { type: "stack", gap: 8, children: cards },
                ],
            };
        },
        onAction(action, value) {
            void performAction(action, value).catch(error => log.error(error));
        },
    },
});

definePlugin({
    name: "CustomSounds",
    description: "Customize Discord's sounds.",
    tags: ["Customisation", "Notifications", "Voice"],
    authors: [Devs.ScattrdBlade, Devs.TheKodeToad],
    settings,

    audioProcessor(data) {
        if (settings.store.soundpack) {
            const name = equicord.audio.soundpacks()
                .flatMap(pack => Object.entries(equicord.audio.getSoundpackMap(pack)))
                .find(([, variant]) => variant === data.audio)?.[0] ?? data.audio;
            data.audio = equicord.audio.getSoundpackMap(String(settings.store.soundpack))[name] ?? name;
        }
        const override = getOverride(soundTypes.find(sound => sound.seasonal?.includes(data.audio))?.id || data.audio);
        if (!override?.enabled) return;
        if (override.selectedSound === "custom") {
            const dataUri = override.selectedFileId ? audioFiles[override.selectedFileId]?.dataUri : undefined;
            if (!dataUri) return;
            data.audio = dataUri;
        } else if (override.selectedSound !== "default") {
            data.audio = override.selectedSound;
        }
        data.volume *= override.volume / 100;
    },

    async start() {
        audioFiles = (await DataStore.get<Record<string, StoredAudioFile>>(AUDIO_STORE_KEY)) ?? {};
    },

    stop() {
        previewPlayer?.delete();
        previewPlayer = undefined;
    },
});
