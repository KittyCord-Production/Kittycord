import { AudioType } from "@api/AudioPlayer";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "media-playback-speed";
const STYLE_CSS = `
.vc-media-playback-speed-icon {
    background-color: transparent;
    height: 100%;
    z-index: 2;
    line-height: 0;
    color: var(--interactive-text-default);
}
.vc-media-playback-speed-icon:hover {
    color: var(--interactive-text-hover);
}
`;

function isVideoUrl(url: string): boolean {
    return /\.(?:mp4|webm|mov|mkv)(?:\?|$)/i.test(url);
}

const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.25, 2.5, 2.75, 3, 3.25, 3.5] as const;

const settings = definePluginSettings({
    defaultVoiceMessageSpeed: {
        type: OptionType.SLIDER,
        default: 1,
        description: "Voice messages",
        markers: SPEEDS,
    },
    defaultVideoSpeed: {
        type: OptionType.SLIDER,
        default: 1,
        description: "Videos",
        markers: SPEEDS,
    },
    defaultAudioSpeed: {
        type: OptionType.SLIDER,
        default: 1,
        description: "Audios",
        markers: SPEEDS,
    },
});

const cleanups: (() => void)[] = [];

function isVoiceMessageUrl(url: string): boolean {
    return /voice-message\.(?:ogg|opus|mp3|wav)/i.test(url) || /\/voice-messages\//i.test(url);
}

definePlugin({
    name: "MediaPlaybackSpeed",
    description: "Allows changing the (default) playback speed of media embeds",
    tags: ["Chat", "Media"],
    authors: [Devs.D3SOX],
    settings,

    audioProcessor(data) {
        if (data.type !== AudioType.URL || data.speed !== 1) return;
        const target = isVoiceMessageUrl(data.audio)
            ? settings.store.defaultVoiceMessageSpeed
            : isVideoUrl(data.audio)
                ? settings.store.defaultVideoSpeed
                : settings.store.defaultAudioSpeed;
        if (typeof target === "number" && target > 0) data.speed = target;
    },

    start() {
        cleanups.push(
            registerStyle(STYLE_ID, STYLE_CSS),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
