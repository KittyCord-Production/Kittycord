import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    title1: {
        type: OptionType.COMPONENT,
        description: "",
        render(): Equicord.UiNode {
            return { type: "heading", title: "Appearance" };
        },
    },
    uncollapseSettingsByDefault: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Automatically uncollapse voice settings by default",
    },
    title2: {
        type: OptionType.COMPONENT,
        description: "",
        render(): Equicord.UiNode {
            return { type: "heading", title: "Settings to show" };
        },
    },
    outputVolume: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show an output volume slider",
    },
    inputVolume: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show an input volume slider",
    },
    outputDevice: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show an output device selector",
    },
    inputDevice: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show an input device selector",
    },
    camera: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show a camera selector",
    },
    title3: {
        type: OptionType.COMPONENT,
        description: "",
        render(): Equicord.UiNode {
            return { type: "heading", title: "Headers to show" };
        },
    },
    showOutputVolumeHeader: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show header above output volume slider",
    },
    showInputVolumeHeader: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show header above input volume slider",
    },
    showOutputDeviceHeader: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show header above output device selector",
    },
    showInputDeviceHeader: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show header above input device selector",
    },
    showVideoDeviceHeader: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show header above camera selector",
    },
});

definePlugin({
    name: "VCPanelSettings",
    description: "Control voice settings right from the voice panel",
    tags: ["Utility", "Voice"],
    authors: [Devs.nin0dev],
    settings,
});
