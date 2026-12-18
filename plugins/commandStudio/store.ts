import { get, set } from "@api/Storage";
import { API_URL } from "@utils/branding";

import { parsePackCommands } from "./share";
import { cleanName, MOST_ARGUMENTS, validateName, type CustomCommand } from "./template";

const COMMANDS_KEY = "commands";
const USAGE_KEY = "usage";

export type PackSort = "top" | "featured" | "new";

export interface PackSummary {
    id: string;
    name: string;
    author: string;
    count: number;
    featured: boolean;
    triggers: string[];
}

export interface PackDetails {
    name: string;
    commands: CustomCommand[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function compareNames(a: CustomCommand, b: CustomCommand): number {
    return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
}

function toStored(raw: unknown): CustomCommand | null {
    if (!isRecord(raw)) return null;
    const rawName = typeof raw.name === "string" ? raw.name : "";
    if (validateName(rawName)) return null;
    const argumentsList: string[] = [];
    if (Array.isArray(raw.arguments)) {
        for (const item of raw.arguments) {
            if (typeof item !== "string") continue;
            if (validateName(item)) continue;
            const name = cleanName(item);
            if (argumentsList.includes(name)) continue;
            argumentsList.push(name);
            if (argumentsList.length >= MOST_ARGUMENTS) break;
        }
    }
    return {
        name: cleanName(rawName),
        description: typeof raw.description === "string" ? raw.description.trim() : "",
        response: typeof raw.response === "string" ? raw.response : "",
        arguments: argumentsList,
        onlyMe: raw.onlyMe === true,
    };
}

export function loadCommands(): CustomCommand[] {
    const raw = get<unknown>(COMMANDS_KEY, []);
    const commands: CustomCommand[] = [];
    if (Array.isArray(raw)) {
        for (const item of raw) {
            const command = toStored(item);
            if (command) commands.push(command);
        }
    }
    commands.sort(compareNames);
    return commands;
}

export function saveCommands(commands: CustomCommand[]): void {
    set(COMMANDS_KEY, [...commands].sort(compareNames) as unknown as Equicord.Json);
}

export function bumpUse(name: string): number {
    const raw = get<unknown>(USAGE_KEY, {});
    const usage: Record<string, number> = {};
    if (isRecord(raw)) {
        for (const [key, value] of Object.entries(raw)) {
            if (typeof value === "number" && Number.isFinite(value) && value >= 0) usage[key] = Math.trunc(value);
        }
    }
    const count = (usage[name] ?? 0) + 1;
    usage[name] = count;
    set(USAGE_KEY, usage as unknown as Equicord.Json);
    return count;
}

async function getJson(path: string): Promise<unknown | null> {
    try {
        const response = await fetch(`${API_URL}${path}`, { method: "GET" });
        if (!response.ok) return null;
        return await response.json<unknown>();
    } catch {
        return null;
    }
}

function parseSummary(raw: unknown): PackSummary | null {
    if (!isRecord(raw)) return null;
    const rawId = raw.id;
    const id = typeof rawId === "string" ? rawId : typeof rawId === "number" && Number.isFinite(rawId) ? String(rawId) : "";
    if (!id) return null;
    const name = typeof raw.name === "string" ? raw.name : "";
    const author = typeof raw.authorName === "string"
        ? raw.authorName
        : typeof raw.author === "string" ? raw.author : "";
    const rawCount = raw.commandCount;
    const countValue = typeof rawCount === "number" ? rawCount : typeof rawCount === "string" ? Number(rawCount) : 0;
    const count = Number.isFinite(countValue) && countValue > 0 ? Math.trunc(countValue) : 0;
    const triggers = Array.isArray(raw.triggers) ? raw.triggers.filter((value): value is string => typeof value === "string") : [];
    return { id, name, author, count, featured: raw.featured === true, triggers };
}

export async function listPacks(sort: PackSort): Promise<PackSummary[] | null> {
    const body = await getJson(`/packs/list?sort=${sort}`);
    if (!isRecord(body)) return null;
    const rawList = Array.isArray(body.packs) ? body.packs : [];
    const packs: PackSummary[] = [];
    for (const raw of rawList) {
        const pack = parseSummary(raw);
        if (pack) packs.push(pack);
    }
    return packs;
}

export async function fetchPack(id: string): Promise<PackDetails | null> {
    const body = await getJson(`/packs/get?id=${encodeURIComponent(id)}`);
    if (!isRecord(body) || !isRecord(body.pack)) return null;
    const pack = body.pack;
    return {
        name: typeof pack.name === "string" ? pack.name : "",
        commands: parsePackCommands(pack.commands),
    };
}
