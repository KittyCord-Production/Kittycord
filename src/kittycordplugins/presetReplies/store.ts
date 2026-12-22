/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { get, update } from "@api/DataStore";

const KEY = "PresetReplies_presets";
const PLACEHOLDER_RE = /\{([\p{L}\p{N}_ -]+)\}/gu;

export interface Preset {
    id: string;
    title: string;
    category: string;
    text: string;
    favorite: boolean;
}

const STARTERS: Preset[] = [
    {
        id: "starter-check",
        title: "Will check",
        category: "General",
        text: "Thanks, I will check that and get back to you.",
        favorite: true
    },
    {
        id: "starter-ticket",
        title: "Ticket update",
        category: "Support",
        text: "Hi {username}, your ticket {ticket} has been updated. Please check it when you have a moment.",
        favorite: false
    },
    {
        id: "starter-screenshot",
        title: "Ask for a screenshot",
        category: "Support",
        text: "Thanks for reporting this. Could you send a screenshot and explain what happened right before the problem started?",
        favorite: false
    },
    {
        id: "starter-rules",
        title: "Rules reminder",
        category: "Moderation",
        text: "Please keep the conversation respectful and on topic. If you need help from staff, open a support ticket instead of arguing in chat.",
        favorite: false
    }
];

export async function loadPresets() {
    return await get<Preset[]>(KEY) ?? STARTERS;
}

export function updatePresets(change: (presets: Preset[]) => Preset[]) {
    return update<Preset[]>(KEY, presets => change(presets ?? STARTERS));
}

export function savePreset(preset: Preset) {
    return updatePresets(presets => presets.some(p => p.id === preset.id)
        ? presets.map(p => p.id === preset.id ? preset : p)
        : [...presets, preset]);
}

export function movePreset(id: string, neighborId: string) {
    return updatePresets(presets => {
        const from = presets.findIndex(p => p.id === id);
        const to = presets.findIndex(p => p.id === neighborId);
        if (from === -1 || to === -1) return presets;

        const next = [...presets];
        [next[from], next[to]] = [next[to], next[from]];
        return next;
    });
}

export function getPlaceholders(text: string) {
    return [...new Set(Array.from(text.matchAll(PLACEHOLDER_RE), match => match[1].trim()))].filter(Boolean);
}

export function fillPlaceholders(text: string, values: Record<string, string>) {
    return text.replace(PLACEHOLDER_RE, (match, name: string) => values[name.trim()]?.trim() || match);
}

function normalize(text: string) {
    return text.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
}

export function searchPresets(presets: Preset[], query: string) {
    const terms = normalize(query).split(/\s+/).filter(Boolean);
    if (!terms.length) return presets;

    const rank = (preset: Preset) => {
        const title = normalize(preset.title);
        if (terms.every(term => title.includes(term))) return title.startsWith(terms[0]) ? 0 : 1;

        const category = normalize(preset.category);
        if (terms.every(term => category.includes(term))) return 2;

        const all = `${title} ${category} ${normalize(preset.text)}`;
        return terms.every(term => all.includes(term)) ? 3 : -1;
    };

    return presets
        .map(preset => ({ preset, rank: rank(preset) }))
        .filter(result => result.rank !== -1)
        .sort((a, b) => a.rank - b.rank)
        .map(result => result.preset);
}
