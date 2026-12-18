const { settingsSync } = equicord;

export const importSettings = settingsSync.importSettings.bind(settingsSync);
export const exportSettings = settingsSync.exportSettings.bind(settingsSync);
export const downloadSettingsBackup = settingsSync.downloadSettingsBackup.bind(settingsSync);
export const uploadSettingsBackup = settingsSync.uploadSettingsBackup.bind(settingsSync);
