import { listCommands, sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    autoFillArguments: {
        description: "Automatically fill command with all arguments instead of just required ones.",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

function parseUserId(raw: string): string | null {
    const trimmed = raw.trim();
    const match = trimmed.match(/^<@!?(\d{17,20})>$/) ?? trimmed.match(/^(\d{17,20})$/);
    return match ? match[1] : null;
}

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
            usage: "/refresh [user|plugin]",
            execute(ctx) {
                const rawArg = ctx.rawArgs.trim();
                const userId = rawArg ? parseUserId(rawArg) : null;
                const channel = ChannelStore.getChannel(ctx.channelId);
                const guildId = channel?.guild_id ? String(channel.guild_id) : undefined;

                if (rawArg && !userId) {
                    const filter = rawArg.toLowerCase();
                    const all = listCommands();
                    const matched = all.filter(
                        c => c.plugin.toLowerCase().includes(filter) || c.name.toLowerCase().includes(filter),
                    );
                    const names = matched.map(c => `/${c.name}`).join(", ");
                    sendBotMessage(
                        ctx.channelId,
                        matched.length > 0
                            ? `Refreshed ${matched.length} local command(s): ${names}`
                            : `No matching commands found for "${rawArg}".`,
                    );
                    return { cancel: true };
                }

                sendBotMessage(ctx.channelId, { content: "Refreshing application commands..." });

                void (async () => {
                    try {
                        const refreshed: string[] = [];
                        const indexedCommands = new Map<string, Record<string, any>>();
                        const botToAppIds = new Map<string, Set<string>>();
                        const recordIndex = (body: any): number => {
                            const cmds: any[] = Array.isArray(body?.application_commands) ? body.application_commands : [];
                            for (const cmd of cmds) {
                                if (cmd?.id) indexedCommands.set(String(cmd.id), cmd);
                            }
                            if (Array.isArray(body?.applications)) {
                                for (const app of body.applications) {
                                    const appId = app?.id ? String(app.id) : "";
                                    const botId = app?.bot?.id ? String(app.bot.id) : "";
                                    if (appId && botId) {
                                        const set = botToAppIds.get(botId) ?? new Set<string>();
                                        set.add(appId);
                                        botToAppIds.set(botId, set);
                                    }
                                }
                            }
                            return cmds.length;
                        };

                        const requests: Array<Promise<void>> = [
                            RestAPI.get({ url: `/channels/${ctx.channelId}/application-command-index` })
                                .then(res => {
                                    const count = recordIndex(res.body);
                                    refreshed.push(`channel (${count})`);
                                }),
                        ];

                        if (guildId) {
                            requests.push(
                                RestAPI.get({ url: `/guilds/${guildId}/application-command-index` })
                                    .then(res => {
                                        const count = recordIndex(res.body);
                                        refreshed.push(`guild (${count})`);
                                    }),
                            );
                        }

                        let target: Record<string, any> | undefined;
                        if (userId) {
                            target = UserStore.getUser(userId);
                            if (!target) {
                                try {
                                    const userRes = await RestAPI.get<Record<string, any>>({
                                        url: `/users/${userId}/profile`,
                                        query: guildId ? { guild_id: guildId } : undefined,
                                    });
                                    if (userRes.ok && userRes.body) target = userRes.body.user ?? userRes.body;
                                } catch { }
                            }
                            requests.push(
                                RestAPI.get({ url: "/users/@me/application-command-index" })
                                    .then(res => {
                                        const count = recordIndex(res.body);
                                        if (!target?.bot) refreshed.push(`user (${count})`);
                                    }),
                            );
                        }

                        const results = await Promise.allSettled(requests);
                        const ok = results.some(r => r.status === "fulfilled");
                        const localCount = listCommands().length;
                        if (ok) {
                            if (userId && target?.bot) {
                                const matchingAppIds = new Set<string>([userId, ...(botToAppIds.get(userId) ?? [])]);
                                let botCmdCount = 0;
                                for (const cmd of indexedCommands.values()) {
                                    if (matchingAppIds.has(String(cmd.application_id ?? ""))) botCmdCount++;
                                }
                                const botLabel = target.username || userId;
                                refreshed.push(
                                    botCmdCount > 0
                                        ? `bot ${botLabel} (${botCmdCount} cached in index)`
                                        : `bot ${botLabel} (0 in current channel/guild/user index; direct /applications/{id}/commands is unavailable on user accounts)`,
                                );
                            }
                            sendBotMessage(ctx.channelId, {
                                content: `Commands refreshed successfully! (${refreshed.join(", ")}; ${localCount} local Kittycord command(s))`,
                            });
                        } else {
                            const firstErr = results.find((r): r is PromiseRejectedResult => r.status === "rejected")?.reason;
                            console.error("[Refresh Command] Error refreshing commands:", firstErr);
                            sendBotMessage(ctx.channelId, {
                                content: "Failed to refresh commands. Check the console for details.",
                            });
                        }
                    } catch (err) {
                        console.error("[Refresh Command] Error refreshing commands:", err);
                        sendBotMessage(ctx.channelId, {
                            content: "Failed to refresh commands. Check the console for details.",
                        });
                    }
                })();

                return { cancel: true };
            },
        },
    ],
});
