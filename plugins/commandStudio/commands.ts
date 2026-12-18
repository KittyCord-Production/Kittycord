import { ApplicationCommandOptionType, findOption, registerCommand, sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { GuildStore, UserStore } from "@api/Stores";
import { readClipboard } from "@utils/clipboard";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";

import { bumpUse, loadCommands } from "./store";
import { expand, parameters, splitSteps, type CustomCommand } from "./template";

const STEP_DELAY_MS = 600;

let active = false;
const registered = new Map<string, () => void>();
const timers = new Set<number>();

function buildOptions(custom: CustomCommand): Equicord.CommandOption[] {
    return parameters(custom.arguments, custom.response).map(parameter => ({
        name: parameter.name,
        description: custom.arguments.length === 0 ? "Text to put into the response" : `Fills in {${parameter.name}}`,
        type: ApplicationCommandOptionType.STRING,
        required: parameter.required,
    }));
}

function scheduleFollowUp(run: () => void) {
    const id = setTimeout(() => {
        timers.delete(id);
        if (active) run();
    }, STEP_DELAY_MS);
    timers.add(id);
}

function sendFollowUps(channelId: string, steps: string[]) {
    let index = 0;
    const next = () => {
        if (!active || index >= steps.length) return;
        const content = steps[index++];
        RestAPI.post({
            url: `/channels/${channelId}/messages`,
            body: { content },
        })
            .then(() => {
                if (!active || index >= steps.length) return;
                scheduleFollowUp(next);
            })
            .catch(error => {
                log.error("Could not send the next message.", error);
                if (active) showToast?.("Could not send the next message.", "danger");
            });
    };
    scheduleFollowUp(next);
}

function runCommand(custom: CustomCommand, args: Equicord.CommandArgument[], ctx: Equicord.CommandContext) {
    const name = custom.name;
    const stored = loadCommands().find(entry => entry.name === name);
    const channelId = ctx.channel.id;
    if (!stored) {
        sendBotMessage(channelId, { content: `/${name} no longer exists.` });
        return;
    }
    const declared = parameters(stored.arguments, stored.response);
    const values: [string, string][] = declared.map(parameter => {
        const value = findOption<string>(args, parameter.name, "");
        return [parameter.name, typeof value === "string" ? value : String(value ?? "")];
    });
    const meRaw = UserStore.getCurrentUser()?.id;
    const guildId = typeof ctx.channel.guild_id === "string" ? ctx.channel.guild_id : "";
    const guild = ctx.guild ?? (guildId ? GuildStore.getGuild(guildId) : undefined);
    const clipboard = stored.response.includes("{clipboard}") ? readClipboard?.() ?? "" : "";
    const steps = splitSteps(expand(stored.response, {
        values,
        me: meRaw != null ? String(meRaw) : null,
        channel: channelId,
        server: typeof guild?.name === "string" ? guild.name : "",
        clipboard,
        now: new Date(),
        count: bumpUse(name),
        random: () => Math.random(),
    }));
    if (steps.length === 0) {
        sendBotMessage(channelId, { content: `/${name} has nothing to send.` });
        return;
    }
    if (stored.onlyMe) {
        sendBotMessage(channelId, { content: steps.join("\n\n") });
        return;
    }
    if (steps.length > 1) sendFollowUps(channelId, steps.slice(1));
    return { content: steps[0] };
}

export function syncCommands(): Set<string> {
    for (const unregister of registered.values()) unregister();
    registered.clear();
    const refused = new Set<string>();
    if (!active) return refused;
    for (const custom of loadCommands()) {
        try {
            const unregister = registerCommand({
                name: custom.name,
                description: custom.description.trim() === "" ? "Your own command" : custom.description.trim(),
                options: buildOptions(custom),
                execute(args, ctx) {
                    return runCommand(custom, args, ctx);
                },
            });
            registered.set(custom.name, unregister);
        } catch (error) {
            log.warn(`/${custom.name} is unavailable.`, error);
            refused.add(custom.name);
        }
    }
    return refused;
}

export function startCommands() {
    active = true;
    syncCommands();
}

export function stopCommands() {
    active = false;
    for (const unregister of registered.values()) unregister();
    registered.clear();
    for (const id of timers) clearTimeout(id);
    timers.clear();
}
