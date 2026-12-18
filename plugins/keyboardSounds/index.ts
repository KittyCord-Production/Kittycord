import { createAudioPlayer } from "@api/AudioPlayer";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import { KEYBOARD_SOUNDS_URL } from "@utils/branding";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BASE_URL = KEYBOARD_SOUNDS_URL;

type PackName = "operagx" | "osu";
type SoundCategory = "others" | "backspaces" | "enters" | "caps" | "arrows";

interface PackDef {
    others: readonly string[];
    backspaces: readonly string[];
    caps?: readonly string[];
    enters?: readonly string[];
    arrows?: readonly string[];
    allowedIgnored?: readonly string[];
}

const packs: Record<PackName, PackDef> = {
    operagx: {
        others: ["click1.wav", "click2.wav", "click3.wav"],
        backspaces: ["backspace.wav"],
    },
    osu: {
        others: ["key-press-1.mp3", "key-press-2.mp3", "key-press-3.mp3", "key-press-4.mp3"],
        backspaces: ["key-delete.mp3"],
        caps: ["key-caps.mp3"],
        enters: ["key-confirm.mp3"],
        arrows: ["key-movement.mp3"],
        allowedIgnored: ["CapsLock", "ArrowUp", "ArrowRight", "ArrowLeft", "ArrowDown"],
    },
};

const ignoredKeys = [
    "CapsLock", "ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight",
    "ArrowUp", "ArrowRight", "ArrowLeft", "ArrowDown", "MediaPlayPause", "MediaStop", "MediaTrackNext", "MediaTrackPrevious",
    "MediaSelect", "MediaEject", "MediaVolumeUp", "MediaVolumeDown", "AudioVolumeUp", "AudioVolumeDown",
];

interface Sound {
    playing: boolean;
    player: Equicord.AudioPlayer;
}

const allSounds: Record<SoundCategory, Sound[]> = {
    backspaces: [],
    caps: [],
    enters: [],
    arrows: [],
    others: [],
};

let chosenPack: PackDef | undefined;
let chosenPackName: PackName = "operagx";
const keysCurrentlyPressed = new Set<string>();

const keyup = (e: KeyboardEvent) => { keysCurrentlyPressed.delete(e.code); };

const keydown = (e: KeyboardEvent) => {
    if (!chosenPack) return;
    if (ignoredKeys.includes(e.code) && !chosenPack.allowedIgnored?.includes(e.key)) return;
    if (keysCurrentlyPressed.has(e.code)) return;
    keysCurrentlyPressed.add(e.code);

    function getRandomSound(soundsArray: Sound[]) {
        const nonplayingSounds = soundsArray.filter(sound => !sound?.playing);
        const pool = nonplayingSounds.length ? nonplayingSounds : soundsArray;
        const chosenSound = pool[Math.floor(Math.random() * pool.length)];

        if (chosenSound) {
            chosenSound.playing = true;
            chosenSound.player.restart();
        }
    }

    if (e.code === "Backspace" && allSounds.backspaces.length) {
        getRandomSound(allSounds.backspaces);
    } else if (e.code === "CapsLock" && allSounds.caps.length) {
        getRandomSound(allSounds.caps);
    } else if (e.code === "Enter" && allSounds.enters.length) {
        getRandomSound(allSounds.enters);
    } else if (["ArrowUp", "ArrowRight", "ArrowLeft", "ArrowDown"].includes(e.code) && allSounds.arrows.length) {
        getRandomSound(allSounds.arrows);
    } else if (allSounds.others.length) {
        getRandomSound(allSounds.others);
    }
};

function clearSounds() {
    for (const sounds of Object.values(allSounds)) for (const sound of sounds) sound.player.delete();
    for (const key of Object.keys(allSounds) as SoundCategory[]) allSounds[key] = [];
}

function assignSounds(volume: number, pack: PackName) {
    clearSounds();
    chosenPackName = pack === "osu" ? "osu" : "operagx";
    chosenPack = packs[chosenPackName];

    function addSounds(key: SoundCategory) {
        const files = chosenPack?.[key];
        if (!files) return;

        for (let i = 0; i < 3; i++) {
            for (const file of files) {
                const sound: Sound = {
                    playing: false,
                    player: createAudioPlayer(`${BASE_URL}/${chosenPackName}/${file}`, {
                        volume,
                        preload: true,
                        persistent: true,
                        onEnded: () => { sound.playing = false; },
                    }),
                };
                allSounds[key].push(sound);
            }
        }
    }

    addSounds("backspaces");
    addSounds("caps");
    addSounds("enters");
    addSounds("arrows");
    addSounds("others");
}

const settings = definePluginSettings({
    volume: {
        description: "Volume of the keyboard sounds.",
        type: OptionType.SLIDER,
        markers: [0, 25, 50, 75, 100],
        stickToMarkers: false,
        default: 100,
        onChange(value) {
            assignSounds(value, settings.store.soundPack);
        },
    },
    soundPack: {
        description: "Sound pack to use.",
        type: OptionType.SELECT,
        options: [
            { label: "OperaGX", value: "operagx" as PackName, default: true },
            { label: "osu!", value: "osu" as PackName },
        ],
        onChange(value) {
            assignSounds(settings.store.volume, value as PackName);
        },
    },
});

definePlugin({
    name: "KeyboardSounds",
    description: "Adds OperaGX or osu! sound effects when typing on your keyboard.",
    tags: ["Fun"],
    authors: [Devs.HypedDomi, EquicordDevs.Etorix],
    settings,

    start() {
        assignSounds(settings.store.volume, settings.store.soundPack);
        addKeyListener("keyup", keyup, { passive: true });
        addKeyListener("keydown", keydown, { passive: true });
    },

    stop() {
        clearSounds();
        removeKeyListener("keyup", keyup);
        removeKeyListener("keydown", keydown);
    },
});
