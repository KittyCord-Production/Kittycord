const { settingsSync } = equicord;

export const getCloudSyncDirection = settingsSync.getCloudSyncDirection.bind(settingsSync);
export const setCloudSyncDirection = settingsSync.setCloudSyncDirection.bind(settingsSync);
export const areLocalSettingsDirty = settingsSync.areLocalSettingsDirty.bind(settingsSync);
export const markLocalSettingsDirty = settingsSync.markLocalSettingsDirty.bind(settingsSync);
export const markLocalSettingsClean = settingsSync.markLocalSettingsClean.bind(settingsSync);
export const shouldCloudSync = settingsSync.shouldCloudSync.bind(settingsSync);
export const putCloudSettings = settingsSync.putCloudSettings.bind(settingsSync);
export const getCloudSettings = settingsSync.getCloudSettings.bind(settingsSync);
export const deleteCloudSettings = settingsSync.deleteCloudSettings.bind(settingsSync);
export const eraseAllCloudData = settingsSync.eraseAllCloudData.bind(settingsSync);
