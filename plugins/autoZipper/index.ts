import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

definePlugin({
    name: "AutoZipper",
    description: "Automatically zips specified file types and folders before uploading to Discord",
    tags: ["Chat", "Organisation"],
    authors: [EquicordDevs.SSnowly],
    settings: definePluginSettings({
        extensions: {
            type: OptionType.STRING,
            description: "Comma-separated list of file extensions to auto-zip (e.g., .psd,.blend,.exe,.dmg)",
            default: ".psd,.blend,.exe,.dmg,.app,.apk,.iso",
        },
    }),
});
