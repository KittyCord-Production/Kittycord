export const getUserSetting = equicord.userSettings.get.bind(equicord.userSettings);
export const getUserSettings = equicord.userSettings.getAll.bind(equicord.userSettings);
export const getUserSettingsProto = equicord.userSettings.getProto.bind(equicord.userSettings);
export const updateUserSettings = equicord.userSettings.update.bind(equicord.userSettings);
export const onUserSettingsChange = equicord.userSettings.onChange.bind(equicord.userSettings);
