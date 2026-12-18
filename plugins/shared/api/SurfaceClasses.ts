export type SurfaceId = Equicord.SurfaceId;
export type SurfaceProvidedProps = Equicord.SurfaceProvidedProps;
export type SurfacePropsProvider = () => SurfaceProvidedProps | undefined;

export const isSurfaceAvailable = equicord.SurfaceClasses.isAvailable.bind(equicord.SurfaceClasses);
export const addSurfacePropsProvider = equicord.SurfaceClasses.addSurfacePropsProvider.bind(equicord.SurfaceClasses);
export const notifySurfaceClassesChanged = equicord.SurfaceClasses.notifySurfaceClassesChanged.bind(equicord.SurfaceClasses);
export const getSurfaceData = equicord.SurfaceClasses.getSurfaceData.bind(equicord.SurfaceClasses);
