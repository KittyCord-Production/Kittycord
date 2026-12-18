export const get = equicord.dataStore.get.bind(equicord.dataStore);
export const set = equicord.dataStore.set.bind(equicord.dataStore);
export const getMany = equicord.dataStore.getMany.bind(equicord.dataStore);
export const setMany = equicord.dataStore.setMany.bind(equicord.dataStore);
export const update = equicord.dataStore.update.bind(equicord.dataStore);
export const del = equicord.dataStore.del.bind(equicord.dataStore);
export const delMany = equicord.dataStore.delMany.bind(equicord.dataStore);
export const clear = equicord.dataStore.clear.bind(equicord.dataStore);
export const keys = equicord.dataStore.keys.bind(equicord.dataStore);
export const values = equicord.dataStore.values.bind(equicord.dataStore);
export const entries = equicord.dataStore.entries.bind(equicord.dataStore);
export const createStore = equicord.dataStore.createStore.bind(equicord.dataStore);

export type UseStore = Equicord.DataStoreHandle;
