export type MessageObject = Equicord.OutgoingMessage;
export type MessageEditObject = Equicord.EditedMessage;
export type SendMessageOptions = Equicord.SendMessageOptions;
export type SendMessageProps = Equicord.SendMessageProps;
export type MessageClickEvent = Equicord.MessageClickEvent;

export type MessageSendListener = (channelId: string, messageObj: MessageObject, options: SendMessageOptions, props: SendMessageProps) => void | { cancel: boolean; };
export type MessageEditListener = (channelId: string, messageId: string, messageObj: MessageEditObject) => void | { cancel: boolean; };
export type MessageClickListener = (message: Record<string, any>, channel: Record<string, any>, event: MessageClickEvent) => void;

const sendListeners = new Map<MessageSendListener, () => void>();
const editListeners = new Map<MessageEditListener, () => void>();
const clickListeners = new Map<MessageClickListener, () => void>();

export function addMessagePreSendListener(listener: MessageSendListener) {
    sendListeners.get(listener)?.();
    sendListeners.set(listener, equicord.messages.onBeforeSend(listener));
    return listener;
}

export function addMessagePreEditListener(listener: MessageEditListener) {
    editListeners.get(listener)?.();
    editListeners.set(listener, equicord.messages.onBeforeEdit(listener));
    return listener;
}

export function removeMessagePreSendListener(listener: MessageSendListener) {
    sendListeners.get(listener)?.();
    return sendListeners.delete(listener);
}

export function removeMessagePreEditListener(listener: MessageEditListener) {
    editListeners.get(listener)?.();
    return editListeners.delete(listener);
}

export function addMessageClickListener(listener: MessageClickListener) {
    clickListeners.get(listener)?.();
    clickListeners.set(listener, equicord.messages.onClick(listener));
    return listener;
}

export function removeMessageClickListener(listener: MessageClickListener) {
    clickListeners.get(listener)?.();
    return clickListeners.delete(listener);
}
