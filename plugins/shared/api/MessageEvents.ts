export const addMessagePreSendListener = equicord.messages.onBeforeSend.bind(equicord.messages);
export const addMessagePreEditListener = equicord.messages.onBeforeEdit.bind(equicord.messages);
