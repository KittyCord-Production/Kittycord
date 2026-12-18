import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const SPOTIFY_AUDIO_RE = /^https?:\/\/(?:[^/]+\.)?(?:spotify\.com|scdn\.co|spotifycdn\.com)(?:\/|$)/i;

const settings = definePluginSettings({
    volume: {
        type: OptionType.SLIDER,
        description: "The volume % to set for spotify embeds. Anything above 10% is veeeery loud",
        markers: [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
        stickToMarkers: false,
        default: 10,
    },
});

definePlugin({
    name: "FixSpotifyEmbeds",
    description: "Fixes spotify embeds being incredibly loud by letting you customise the volume",
    tags: ["Media", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    audioProcessor(data) {
        if (SPOTIFY_AUDIO_RE.test(data.audio)) data.volume = Number(settings.store.volume ?? 10);
    },
});
