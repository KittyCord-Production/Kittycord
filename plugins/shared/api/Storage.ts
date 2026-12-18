export const get = equicord.storage.get.bind(equicord.storage);
export const set = equicord.storage.set.bind(equicord.storage);
const _delete = equicord.storage.delete.bind(equicord.storage);
export { _delete as delete };
