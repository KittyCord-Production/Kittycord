const popover = equicord.ui.messagePopover;

export function addMessagePopoverButton(id: string, render: Equicord.MessagePopoverButtonFactory, icon?: string): void;
export function addMessagePopoverButton(id: string, meta?: Equicord.UiSlotMeta, target?: string): () => void;
export function addMessagePopoverButton(id: string, render?: Equicord.MessagePopoverButtonFactory | Equicord.UiSlotMeta, iconOrTarget?: string) {
    return typeof render === "function"
        ? popover.addMessagePopoverButton(id, render, iconOrTarget)
        : popover.add(id, render, iconOrTarget);
}
export const updateMessagePopoverButton = popover.update.bind(popover);
export const removeMessagePopoverButton = popover.removeMessagePopoverButton.bind(popover);
export const listMessagePopoverButtons = popover.list.bind(popover);
export const openMessagePopoverButtonMenu = popover.openMenu.bind(popover);
