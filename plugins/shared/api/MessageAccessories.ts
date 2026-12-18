export const addMessageAccessoryButton = equicord.ui.messageAccessories.add.bind(equicord.ui.messageAccessories);
export const updateMessageAccessoryButton = equicord.ui.messageAccessories.update.bind(equicord.ui.messageAccessories);
export const removeMessageAccessoryButton = equicord.ui.messageAccessories.remove.bind(equicord.ui.messageAccessories);
export const listMessageAccessoryButtons = equicord.ui.messageAccessories.list.bind(equicord.ui.messageAccessories);
export const openMessageAccessoryButtonMenu = equicord.ui.messageAccessories.openMenu.bind(equicord.ui.messageAccessories);
export const addMessageAccessory = equicord.ui.messageAccessories.addMessageAccessory.bind(equicord.ui.messageAccessories);
export const removeMessageAccessory = equicord.ui.messageAccessories.removeMessageAccessory.bind(equicord.ui.messageAccessories);

export type MessageAccessoryFactory = Equicord.MessageAccessoryFactory;
export type MessageAccessory = { render: MessageAccessoryFactory; position?: number; };
