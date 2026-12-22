/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { Button } from "@components/Button";
import { Heading } from "@components/Heading";
import { StarFilled, StarOutlined } from "@components/Icons";
import { Paragraph } from "@components/Paragraph";
import { classNameFactory } from "@utils/css";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { useAwaiter, useForceUpdater } from "@utils/react";
import { Alerts, Clickable, ContextMenuApi, Menu, openModal, ScrollerThin, showToast, TextInput, useState } from "@webpack/common";
import type { KeyboardEvent, MouseEvent } from "react";

import { EditModal } from "./EditModal";
import { fillPlaceholders, getPlaceholders, loadPresets, movePreset, type Preset, savePreset, searchPresets, updatePresets } from "./store";

const cl = classNameFactory("vc-presetReplies-");

interface PanelProps {
    onClose(): void;
}

interface PlaceholderFormProps {
    preset: Preset;
    onBack(): void;
    onInsert(text: string): void;
}

function PlaceholderForm({ preset, onBack, onInsert }: PlaceholderFormProps) {
    const [values, setValues] = useState<Record<string, string>>({});
    const text = fillPlaceholders(preset.text, values);

    return (
        <form
            className={cl("form")}
            onSubmit={event => {
                event.preventDefault();
                event.stopPropagation();
                onInsert(text);
            }}
        >
            <Heading>{preset.title}</Heading>
            <ScrollerThin className={cl("fields")}>
                {getPlaceholders(preset.text).map((name, i) => (
                    <TextInput
                        key={name}
                        label={name}
                        autoFocus={i === 0}
                        value={values[name] ?? ""}
                        onChange={value => setValues(current => ({ ...current, [name]: value }))}
                    />
                ))}
            </ScrollerThin>
            <ScrollerThin className={cl("preview")}>{text}</ScrollerThin>
            <div className={cl("actions")}>
                <Button type="button" size="small" variant="secondary" onClick={onBack}>Back</Button>
                <Button type="submit" size="small">Insert</Button>
            </div>
        </form>
    );
}

export function PresetPanel({ onClose }: PanelProps) {
    const [signal, refresh] = useForceUpdater(true);
    const [presets, error] = useAwaiter(loadPresets, { fallbackValue: null, deps: [signal] });
    const [query, setQuery] = useState("");
    const [filter, setFilter] = useState("all");
    const [hovered, setHovered] = useState<Preset | null>(null);
    const [filling, setFilling] = useState<Preset | null>(null);

    const categories = [...new Set(presets?.map(p => p.category))].sort((a, b) => a.localeCompare(b));
    const filters = [
        { id: "all", label: "All" },
        { id: "favorites", label: "Favorites" },
        ...categories.map(name => ({ id: `category:${name}`, label: name }))
    ];
    const visible = searchPresets(
        (presets ?? []).filter(p => filter === "all" || (filter === "favorites" ? p.favorite : filter === `category:${p.category}`)),
        query
    );

    async function save(change: Promise<void>) {
        try {
            await change;
            refresh();
        } catch {
            showToast({ text: "Could not save your presets.", variant: "critical" });
        }
    }

    function insert(text: string, keepOpen = false) {
        if (!keepOpen) onClose();
        insertTextIntoChatInputBox(text);
    }

    function edit(preset?: Preset) {
        onClose();
        openModal(props => <EditModal {...props} preset={preset} categories={categories} />);
    }

    function remove(preset: Preset) {
        onClose();
        Alerts.show({
            title: "Delete preset?",
            body: `"${preset.title}" will be gone for good.`,
            confirmText: "Delete",
            cancelText: "Cancel",
            confirmColor: "danger",
            onConfirm: () => save(updatePresets(all => all.filter(p => p.id !== preset.id)))
        });
    }

    function openMenu(event: MouseEvent, preset: Preset) {
        const index = visible.indexOf(preset);
        const previous = visible[index - 1];
        const next = visible[index + 1];

        ContextMenuApi.openContextMenu(event, () => (
            <Menu.Menu navId="vc-presetReplies-menu" onClose={ContextMenuApi.closeContextMenu} aria-label="Preset options">
                <Menu.MenuItem id="edit" label="Edit" action={() => edit(preset)} />
                <Menu.MenuItem
                    id="duplicate"
                    label="Duplicate"
                    action={() => save(savePreset({ ...preset, id: crypto.randomUUID(), title: `${preset.title} copy` }))}
                />
                {!query && (
                    <Menu.MenuGroup>
                        <Menu.MenuItem id="move-up" label="Move back" disabled={!previous} action={() => save(movePreset(preset.id, previous.id))} />
                        <Menu.MenuItem id="move-down" label="Move forward" disabled={!next} action={() => save(movePreset(preset.id, next.id))} />
                    </Menu.MenuGroup>
                )}
                <Menu.MenuSeparator />
                <Menu.MenuItem id="delete" label="Delete" color="danger" action={() => remove(preset)} />
            </Menu.Menu>
        ));
    }

    function keepArrowKeys(event: KeyboardEvent) {
        if (event.key === "ArrowLeft" || event.key === "ArrowRight") event.stopPropagation();
    }

    if (filling) {
        return (
            <div className={cl("panel")} role="dialog" aria-label="Fill in preset" onKeyDown={keepArrowKeys}>
                <PlaceholderForm preset={filling} onBack={() => setFilling(null)} onInsert={insert} />
            </div>
        );
    }

    return (
        <div className={cl("panel")} role="dialog" aria-label="Preset replies" onKeyDown={keepArrowKeys}>
            <div className={cl("header")}>
                <div className={cl("search")}>
                    <TextInput autoFocus value={query} onChange={setQuery} placeholder="Search presets" aria-label="Search presets" />
                </div>
                <Button size="medium" onClick={() => edit()}>New</Button>
            </div>

            <div className={cl("filters")}>
                {filters.map(({ id, label }) => (
                    <Button
                        key={id}
                        size="min"
                        variant={filter === id ? "primary" : "secondary"}
                        aria-pressed={filter === id}
                        onClick={() => setFilter(id)}
                    >
                        {label}
                    </Button>
                ))}
            </div>

            <ScrollerThin className={cl("results")}>
                {visible.length > 0 ? (
                    <div className={cl("grid")}>
                        {visible.map(preset => (
                            <div
                                key={preset.id}
                                className={cl("card")}
                                onMouseEnter={() => setHovered(preset)}
                                onMouseLeave={() => setHovered(null)}
                                onContextMenu={event => openMenu(event, preset)}
                            >
                                <Clickable
                                    className={cl("insert")}
                                    onFocus={() => setHovered(preset)}
                                    onClick={event => getPlaceholders(preset.text).length
                                        ? setFilling(preset)
                                        : insert(preset.text, event.shiftKey)}
                                >
                                    <span className={cl("title")}>{preset.title}</span>
                                    {query && <span className={cl("excerpt")}>{preset.text}</span>}
                                </Clickable>
                                <Button
                                    size="iconOnly"
                                    variant="none"
                                    className={cl("star", { starred: preset.favorite })}
                                    aria-label={`Favorite ${preset.title}`}
                                    aria-pressed={preset.favorite}
                                    onClick={() => save(savePreset({ ...preset, favorite: !preset.favorite }))}
                                >
                                    {preset.favorite ? <StarFilled width={18} height={18} /> : <StarOutlined width={18} height={18} />}
                                </Button>
                            </div>
                        ))}
                    </div>
                ) : presets && (
                    <Paragraph className={cl("empty")}>
                        {presets.length ? "No presets found." : "No presets yet. Click New to write your first one."}
                    </Paragraph>
                )}
                {error && <Paragraph className={cl("empty")}>Could not load your presets.</Paragraph>}
            </ScrollerThin>

            <ScrollerThin className={cl("footer")}>
                {hovered?.text ?? "Click to insert, shift click to insert several, right click to edit."}
            </ScrollerThin>
        </div>
    );
}
