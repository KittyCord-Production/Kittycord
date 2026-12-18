import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    quoteFont: {
        type: OptionType.SELECT,
        description: "Font for quote text (author/username always use M PLUS Rounded 1c)",
        options: [
            { label: "M PLUS Rounded 1c", value: "M PLUS Rounded 1c", default: true },
            { label: "Open Sans", value: "Open Sans" },
            { label: "Momo Signature", value: "Momo Signature" },
            { label: "Lora", value: "Lora" },
            { label: "Merriweather", value: "Merriweather" },
        ],
    },
    watermark: {
        type: OptionType.STRING,
        description: "Custom watermark text (max 32 characters)",
        default: "Made with Kittycord",
    },
    grayscale: {
        type: OptionType.BOOLEAN,
        description: "Enable grayscale by default",
        default: true,
        hidden: true,
    },
    showWatermark: {
        type: OptionType.BOOLEAN,
        description: "Show watermark by default",
        default: false,
        hidden: true,
    },
    saveAsGif: {
        type: OptionType.BOOLEAN,
        description: "Save as GIF by default",
        default: false,
        hidden: true,
    },
});

definePlugin({
    name: "Quoter",
    description: "Adds the ability to create an inspirational quote image from a message.",
    tags: ["Chat"],
    authors: [Devs.Samwich, Devs.thororen, EquicordDevs.neoarz, Devs.prism],
    settings,
});
