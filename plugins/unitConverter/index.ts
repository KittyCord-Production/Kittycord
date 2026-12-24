import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const MAX_ACCESSORIES = 100;
const accessoryDisposers = new Map<string, () => void>();

const settings = definePluginSettings({
    myUnits: {
        type: OptionType.SELECT,
        description: "the units you use and want things converted to. defaults to imperial",
        options: [
            { default: true, label: "Imperial", value: "imperial" },
            { label: "Metric", value: "metric" },
        ],
    },
});

interface ConversionRule {
    regex: RegExp;
    convert: (...groups: string[]) => string;
}

const regexes: Record<"imperial" | "metric", Record<string, ConversionRule>> = {
    imperial: {
        farenheight: {
            regex: /(-?\d+(?:\.\d+)?)°?(f)(?!\w)/ig,
            convert(...groups) {
                const c = ((parseFloat(groups[1]) - 32) * (5 / 9)).toFixed(2);
                return `${c}°C`;
            },
        },
        feetInchesMark: {
            regex: /(\d+)(') ?(\d+(?:\.\d+)?)("|'')?/g,
            convert(...groups) {
                let ftin = parseFloat(groups[1]) / 3.281;
                ftin += parseFloat(groups[3]) / 39.37;
                return `${ftin.toFixed(2)}m`;
            },
        },
        feetWord: {
            regex: /(\d+(?:\.\d+)?) *(f(ee)?t)(?! *\d)/ig,
            convert(...groups) {
                const ft = (parseFloat(groups[1]) / 3.281).toFixed(2);
                return `${ft}m`;
            },
        },
        inchesWord: {
            regex: /(?<!\d+ *(?:f(?:ee|oo)?t) *)(\d+(?:\.\d+)?) *(in(?:ches?)?)/ig,
            convert(...groups) {
                const inches = (parseFloat(groups[1]) / 2.54).toFixed(2);
                return `${inches}cm`;
            },
        },
        feetInchesWord: {
            regex: /(\d+) *(f(?:ee|oo)?t) *(\d+(?:\.\d+)?) *(in(?:ches?)?)/ig,
            convert(...groups) {
                let ftin = parseFloat(groups[1]) / 3.281;
                ftin += parseFloat(groups[3]) / 39.37;
                return `${ftin.toFixed(2)}m`;
            },
        },
        poundWord: {
            regex: /(\d+(?:\.\d+)?) *(lbs?|pounds?)(?! ?\d)/ig,
            convert(...groups) {
                const lbs = (parseFloat(groups[1]) / 2.205).toFixed(2);
                return `${lbs}kg`;
            },
        },
        poundOunceWord: {
            regex: /(\d+(?:\.\d+)?) *(lbs?|pounds?) *(\d+(?:\.\d+)?) *(ozs?|ounces?)/ig,
            convert(...groups) {
                let lbs = (parseInt(groups[1]) / 2.205);
                lbs += (parseFloat(groups[2]) / 35.274);
                return `${lbs.toFixed(2)}kg`;
            },
        },
        ounceWord: {
            regex: /(\d+(?:\.\d+)?) ?(ounces?|oz)/gi,
            convert(...groups) {
                const ozs = (parseFloat(groups[1]) * 28.35).toFixed(2);
                return `${ozs}g`;
            },
        },
        milesPerHour: {
            regex: /(\d+(?:\.\d+)?) ?(m(?:p|\/)h)/gi,
            convert(...groups) {
                const mph = (parseFloat(groups[1]) * 1.609).toFixed(2);
                return `${mph}km/h`;
            },
        },
    },
    metric: {
        celcius: {
            regex: /(-?\d+(?:\.\d+)?)\s?°?c(?!\w)/ig,
            convert(...groups) {
                const f = ((parseFloat(groups[1]) * (9 / 5)) + 32).toFixed(2);
                return `${f}°F`;
            },
        },
        centimeters: {
            regex: /(\d+(?:\.\d+)?) ?(cm|centimeters?)(?!\w)/gi,
            convert(...groups) {
                const cm = (parseFloat(groups[1]) / 2.54).toFixed(2);
                return `${cm}in`;
            },
        },
        meters: {
            regex: /(\d+(?:\.\d+)?) ?(m|meters?)(?!\w)/gi,
            convert(...groups) {
                const totalFeet = parseFloat(groups[1]) * 3.28084;
                const feet = Math.floor(totalFeet);
                const inches = parseFloat(((totalFeet - feet) * 12).toFixed(2));
                if (inches >= 12) return `${feet + 1}ft`;
                if (inches === 0) return `${feet}ft`;
                return `${feet}ft${inches.toFixed(2)}in`;
            },
        },
        kilometers: {
            regex: /(\d+(?:\.\d+)?) ?(km|kilometers?|kms?)(?!\w)/gi,
            convert(...groups) {
                const m = (parseFloat(groups[1]) / 1.609).toFixed(2);
                return `${m}mi`;
            },
        },
        grams: {
            regex: /(\d+(?:\.\d+)?) ?(grams?|g)/gi,
            convert(...groups) {
                const g = (parseFloat(groups[1]) / 28.35).toFixed(2);
                return `${g}oz(s)`;
            },
        },
        kilograms: {
            regex: /(\d+(?:\.\d+)?) ?(kg|kilo(?:gram)?s?)/gi,
            convert(...groups) {
                const kg = (parseFloat(groups[1]) * 2.205).toFixed(2);
                return `${kg}lb(s)`;
            },
        },
        kilometersPerHour: {
            regex: /(\d+(?:\.\d+)?) ?(km\/h|kmph|kph|kilometers?\/?h)/gi,
            convert(...groups) {
                const kph = (parseFloat(groups[1]) / 1.609).toFixed(2);
                return `${kph}mph`;
            },
        },
    },
};

function convert(message: string): string {
    const rules = settings.store.myUnits === "imperial" ? regexes.metric : regexes.imperial;
    let newMessage = message;
    for (const unit in rules) {
        newMessage = newMessage.replaceAll(rules[unit].regex, rules[unit].convert);
    }
    return newMessage;
}

function attachConversionAccessory(messageId: string, conversion: string): void {
    const existing = accessoryDisposers.get(messageId);
    if (existing) {
        existing();
        accessoryDisposers.delete(messageId);
    }
    if (accessoryDisposers.size >= MAX_ACCESSORIES) {
        const oldest = accessoryDisposers.keys().next().value;
        if (oldest !== undefined) {
            accessoryDisposers.get(oldest)?.();
            accessoryDisposers.delete(oldest);
        }
    }
    const dispose = addMessageAccessoryButton(
        `unit-converter-${messageId}`,
        {
            icon: "icons/ArrowsLeftRight.svg",
            node: {
                type: "row",
                gap: 4,
                align: "center",
                children: [
                    { type: "icon", icon: "icons/ArrowsLeftRight.svg", size: 16 },
                    { type: "text", text: `${conversion} - ` },
                    { type: "button", id: "unit-converter-dismiss", label: "Dismiss", variant: "secondary", size: "small", action: "dismiss" },
                ],
            },
            onClick(event) {
                if (event.action !== "dismiss") return;
                dispose();
                accessoryDisposers.delete(messageId);
            },
        },
        messageId,
    );
    accessoryDisposers.set(messageId, dispose);
}

definePlugin({
    name: "UnitConverter",
    description: "Converts metric units to Imperial units and vice versa",
    tags: ["Utility"],
    authors: [Devs.sadan],
    settings,

    messagePopoverButton: {
        icon: "icons/ArrowsLeftRight.svg",
        render(message) {
            if (!message.content) return null;
            return {
                label: "Convert Units",
                icon: "icons/ArrowsLeftRight.svg",
                onClick(event) {
                    if (event.messageId) attachConversionAccessory(event.messageId, convert(String(message.content)));
                },
            };
        },
    },

    stop() {
        for (const dispose of accessoryDisposers.values()) {
            dispose();
        }
        accessoryDisposers.clear();
    },

    gateway: {
        MESSAGE_DELETE(data: Record<string, any>) {
            const id = typeof data?.id === "string" ? data.id : "";
            if (!id) return;
            const dispose = accessoryDisposers.get(id);
            if (dispose) {
                dispose();
                accessoryDisposers.delete(id);
            }
        },
        MESSAGE_DELETE_BULK(data: Record<string, any>) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                const key = String(id);
                const dispose = accessoryDisposers.get(key);
                if (dispose) {
                    dispose();
                    accessoryDisposers.delete(key);
                }
            }
        },
    },
});
