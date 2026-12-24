import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    autoFillArguments: {
        description: "Automatically fill command with all arguments instead of just required ones.",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

definePlugin({
    name: "BetterCommands",
    description: "Enhances the command system with miscellaneous improvements.",
    tags: ["Appearance", "Commands", "Shortcuts"],
    authors: [Devs.thororen],
    settings,

    commands: [
        {
            name: "refresh",
            description: "Refreshes the specified applications commands locally",
            options: [
                {
                    name: "user",
                    description: "specific user to try and refresh",
                    type: ApplicationCommandOptionType.USER,
                },
            ],
            inputType: ApplicationCommandInputType.BOT,
            execute: async (opts, ctx) => {
                try {
                    const channelId = ctx.channel.id;
                    const guildId = ctx.guild?.id;
                    const user = findOption<string>(opts, "user");
                    sendBotMessage(ctx.channel.id, {
                        content: "Refreshing application commands...",
                    });
                    const requests = [RestAPI.get({ url: `/channels/${channelId}/application-command-index` })];
                    if (guildId) requests.push(RestAPI.get({ url: `/guilds/${guildId}/application-command-index` }));
                    if (user && !UserStore.getUser(user)?.bot) requests.push(RestAPI.get({ url: "/users/@me/application-command-index" }));
                    await Promise.allSettled(requests);
                    sendBotMessage(ctx.channel.id, {
                        content: "Commands refreshed successfully!",
                    });
                } catch (err) {
                    console.error("[Refresh Command] Error refreshing commands:", err);
                    sendBotMessage(ctx.channel.id, {
                        content: "Failed to refresh commands. Check the console for details.",
                    });
                }
            },
        },
    ],
});
