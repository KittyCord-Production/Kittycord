import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    disableAv1Codec: {
        description: "Make Discord not consider using AV1 for streaming and cameras.",
        type: OptionType.BOOLEAN,
        default: false,
    },
    disableH265Codec: {
        description: "Make Discord not consider using H265 for streaming and cameras.",
        type: OptionType.BOOLEAN,
        default: false,
    },
    disableH264Codec: {
        description: "Make Discord not consider using H264 for streaming and cameras.",
        type: OptionType.BOOLEAN,
        default: false,
    },
    disableVP8Codec: {
        description: "Make Discord not consider using VP8 for streaming and cameras.",
        type: OptionType.BOOLEAN,
        default: false,
    },
    disableVP9Codec: {
        description: "Make Discord not consider using VP9 for streaming and cameras.",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

definePlugin({
    name: "StreamingCodecDisabler",
    description: "Disable video codecs of your choice for streaming and cameras.",
    tags: ["Utility", "Voice"],
    authors: [EquicordDevs.davidkra230],
    settings,
});
