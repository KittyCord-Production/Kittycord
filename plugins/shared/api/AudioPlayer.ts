export const AudioType = equicord.audio.AudioType;
export const createAudioPlayer = equicord.audio.createAudioPlayer.bind(equicord.audio);
export const playAudio = equicord.audio.playAudio.bind(equicord.audio);
export const identifyAudioType = equicord.audio.identifyAudioType.bind(equicord.audio);
export const addAudioProcessor = equicord.audio.addAudioProcessor.bind(equicord.audio);
export const removeAudioProcessor = equicord.audio.removeAudioProcessor.bind(equicord.audio);
export const defaultAudioNames = equicord.audio.defaultAudioNames.bind(equicord.audio);
export const audioProcessorFunctions = equicord.audio.audioProcessorFunctions;

export type AudioType = Equicord.AudioType;
export type AudioProcessor = Equicord.AudioProcessor;
export type AudioCallback = () => void;
export type AudioErrorHandler = (error: Error) => void;
export type PreprocessAudioData = Equicord.PreprocessAudioData;
export type AudioPlayerInterface = Equicord.AudioPlayer;
export type AudioPlayerOptions = Equicord.AudioPlayerOptions;

export function mixPcm(clips: { audio: string; offset: number; pitch: number }[], duration: number, rate = 1): string {
    return "pcm:" + JSON.stringify({ clips, duration, rate });
}
