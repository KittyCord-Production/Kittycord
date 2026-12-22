/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { Button } from "@components/Button";
import { Flex } from "@components/Flex";
import type { RenderModalProps } from "@vencord/discord-types";
import { Modal, TextArea, TextInput, useState } from "@webpack/common";

import { type Preset, savePreset } from "./store";

interface EditModalProps extends RenderModalProps {
    preset?: Preset;
    categories: string[];
}

export function EditModal({ preset, categories, ...modalProps }: EditModalProps) {
    const [title, setTitle] = useState(preset?.title ?? "");
    const [category, setCategory] = useState(preset?.category ?? "General");
    const [text, setText] = useState(preset?.text ?? "");
    const [failed, setFailed] = useState(false);

    async function save() {
        try {
            await savePreset({
                id: preset?.id ?? crypto.randomUUID(),
                title: title.trim(),
                category: category.trim() || "General",
                text,
                favorite: preset?.favorite ?? false
            });
            modalProps.onClose();
        } catch {
            setFailed(true);
        }
    }

    return (
        <Modal
            {...modalProps}
            size="md"
            title={preset ? "Edit preset" : "New preset"}
            notice={failed ? { message: "Could not save this preset. Try again.", type: "critical" } : undefined}
            actions={[
                { text: "Cancel", variant: "secondary", onClick: modalProps.onClose },
                { text: "Save", variant: "primary", onClick: save, disabled: !title.trim() || !text.trim() }
            ]}
        >
            <Flex flexDirection="column" gap={16}>
                <TextInput label="Title" value={title} onChange={setTitle} maxLength={80} placeholder="Ban appeal" autoFocus />
                <TextInput label="Category" value={category} onChange={setCategory} maxLength={30} />
                {categories.length > 0 && (
                    <Flex gap={6} flexWrap="wrap">
                        {categories.map(name => (
                            <Button key={name} size="min" variant={name === category ? "primary" : "secondary"} onClick={() => setCategory(name)}>
                                {name}
                            </Button>
                        ))}
                    </Flex>
                )}
                <TextArea
                    label="Text"
                    description="Words in curly brackets like {username} are asked for before the text is inserted."
                    value={text}
                    onChange={setText}
                    rows={6}
                    autosize
                />
            </Flex>
        </Modal>
    );
}
