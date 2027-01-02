declare namespace Equicord {
    interface OverlayItem {
        x: number;
        y: number;
        size: number;
        opacity?: number;
        color?: string;
        text?: string;
        round?: boolean;
        sprite?: { url: string; columns: number; rows: number; column: number; row: number };
    }

    type ChannelAck = {
        channel_id: string;
        message_id: string;
        /** Null outside a server. */
        guild_id: string | null;
    };

    type FrecencySettings = {
        favoriteGifs: {
            gifs: Record<string, { format: number; src: string; width: number; height: number; order: number; }>;
            hideTooltip: boolean;
        };
    };

    interface Manifest {
        name: string;
        description: string;
        version?: string;
        authors: { name: string; id?: string; }[];
        tags?: string[];
        enabledByDefault?: boolean;
        required?: boolean;
        isVencord?: boolean;
        isModified?: boolean;
        /** Read at build time and applied by Rust before Phoenix runs, so they can't be computed at runtime. */
        patches?: Patch[];
        settingsTab?: SettingsTab;
    }

    interface SettingsTab {
        id: string;
        label: string;
        icon?: string;
        render(): UiNode | null;
        onAction?(action: string, value?: string): void;
    }

    type Patch = MatchPatch | SkipPatch;

    interface MatchPatch {
        /** A string Phoenix uses. Only matches inside the function that loads it, or pointing at that function, count. */
        find?: string;
        /** Hex bytes with ?? for any byte. Needs four fixed bytes in a row and must match exactly once. Skipped on a platform without a pattern. */
        match: { windows?: string; linux?: string; };
        /** Hex bytes written over the start of the match, put back when the plugin is disabled. */
        replace: string;
    }

    /** Keeps Phoenix from loading the address of the function that uses `find`: the last
     * conditional branch before that load is removed or made unconditional. One site only. */
    interface SkipPatch {
        find: string;
        skip: "load";
    }

    interface User {
        id: string;
        username: string;
        globalName: string | null;
        /** Avatar hash for cdn.discordapp.com/avatars/<id>/<hash>.png, null for the default avatar. */
        avatar: string | null;
    }

    type Json = string | number | boolean | null | Json[] | { [key: string]: Json; };
    type TweakName =
        | "composer.gift"
        | "dm.call"
        | "no-f1"
        | "no-animation-message-fade"
        | "spotify-keep-playing-in-voice"
        | "spotify-keep-activity-when-idle"
        | "stay-after-forward"
        | "collapse-channels"
        | "dm.nitro"
        | "dm.shop"
        | "dm.quests"
        | "Record Voice Message"
        | "super-reactions"
        | `quick-reactions-${number}`
        | "keep-dm-calls"
        | "no-afk-move";

    interface OptionBase<T> {
        description?: string;
        /** Shown in place of the key, which is otherwise split at its capitals. */
        displayName?: string;
        placeholder?: string;
        restartNeeded?: boolean;
        /** A function is asked again each time the settings are drawn. */
        hidden?: boolean | ((this: { readonly store: any; }) => boolean);
        disabled?: boolean | ((this: { readonly store: any; }) => boolean);
        onChange?(value: T): void;
        /** Asked before a value the user entered is saved. A string is shown as the error. */
        isValid?(value: T): boolean | string;
    }

    interface StringOption extends OptionBase<string> {
        type: "string";
        default?: string;
        multiline?: boolean;
        componentProps?: { type?: "password"; };
    }

    interface NumberOption extends OptionBase<number> {
        type: "number";
        default?: number;
        min?: number;
        max?: number;
    }

    interface BigIntOption extends OptionBase<bigint> {
        type: "bigint";
        default?: string | bigint;
        min?: bigint;
        max?: bigint;
    }

    interface BooleanOption extends OptionBase<boolean> {
        type: "boolean";
        default?: boolean;
    }

    interface SelectOption<T extends string | number | boolean = string | number | boolean> extends OptionBase<T> {
        type: "select";
        options: readonly { label: string; value: T; default?: boolean; }[];
        default?: T;
    }

    interface SliderOption extends OptionBase<number> {
        type: "slider";
        markers: readonly number[];
        default?: number;
        /** If false, values between the markers can be picked too. */
        stickToMarkers?: boolean;
    }

    interface CustomOption<T = any> extends OptionBase<T> {
        type: "custom";
        default?: T;
    }

    interface UiBoxStyle {
        width?: number;
        height?: number;
        minWidth?: number;
        minHeight?: number;
        maxWidth?: number;
        maxHeight?: number;
        flexGrow?: number;
        flexShrink?: number;
        padding?: number;
        paddingX?: number;
        paddingY?: number;
        radius?: number;
        background?: string;
        activeBackground?: string;
        border?: boolean;
        borderTop?: boolean;
        borderRight?: boolean;
        borderBottom?: boolean;
        borderLeft?: boolean;
        borderColor?: string;
        overflowHidden?: boolean;
        active?: boolean;
        hover?: boolean;
        action?: string;
    }

    type UiNode =
        | { type: "profile_collection"; label: string; action: string; count: number; previews: { src?: string; userId?: string; text?: string; background?: string; icon?: string; }[]; }
        | (UiBoxStyle & { type: "stack"; gap?: number; align?: "start" | "center" | "end" | "stretch"; justify?: "start" | "between" | "center" | "end"; children: UiNode[]; })
        | (UiBoxStyle & { type: "row"; gap?: number; wrap?: boolean; align?: "start" | "center" | "end" | "stretch"; justify?: "start" | "between" | "around" | "center" | "end"; children: UiNode[]; })
        | { type: "scroll"; id?: string; gap?: number; height?: number; maxHeight?: number; width?: number; flexGrow?: number; padding?: number; paddingX?: number; paddingY?: number; children: UiNode[]; }
        | { type: "tabs"; items: readonly { id: string; label: string; }[]; active: string; action?: string; }
        | (UiBoxStyle & { type: "card"; gap?: number; padding?: number; bordered?: boolean; children: UiNode[]; })
        | { type: "divider"; vertical?: boolean; height?: number; }
        | { type: "heading"; title: string; description?: string; }
        | { type: "plugin_card"; name: string; isNew?: boolean; }
        | { type: "plugin_settings"; name: string; }
        | { type: "checkbox"; label: string; value: boolean; action: string; }
        | { type: "text"; text: string; size?: number; weight?: number; color?: "text" | "muted" | "danger" | "positive" | "brand" | "link" | "warn" | string; width?: number; flexGrow?: number; }
        | { type: "dot"; color?: string; size?: number; }
        | { type: "badge"; text: string; color?: string; bg?: string; }
        | { type: "user_mention"; userId: string; name?: string; }
        | { type: "avatar"; userId?: string; name?: string; size?: number; fallbackColor?: string; }
        | { type: "perm_icon"; state: "allowed" | "denied"; }
        | { type: "info_icon"; id?: string; tooltip?: string; }
        /** `width` and `height` fit the image inside that box, `height` alone fills the width and crops. */
        | { type: "image"; src: string; size?: number; width?: number; height?: number; radius?: number; }
        /** Monospace lines on a code background. */
        | { type: "code"; text: string; size?: number; language?: "json"; }
        /** Text with Discord's `<t:seconds:style>` timestamp tags shown as the client shows them. */
        | { type: "markdown"; text: string; size?: number; weight?: number; color?: string; }
        | { type: "notice"; icon?: string; color?: "info" | "warn" | "danger"; text: string; }
        | { type: "input"; id: string; value: string; placeholder?: string; sensitive?: boolean; multiline?: boolean; action: string; }
        /** `onAction` gets the marker or the typed number as text. `stickToMarkers` defaults to true. */
        | { type: "slider"; id: string; value: number; markers: readonly number[]; stickToMarkers?: boolean; disabled?: boolean; action: string; }
        /** A swatch next to a text input for the `#rrggbb` value. */
        | { type: "color"; id: string; value: string; placeholder?: string; action: string; }
        | { type: "select"; id: string; value: string; disabled?: boolean; grow?: boolean; options: readonly { label: string; value: string; }[]; action: string; }
        | { type: "switch"; id: string; label: string; description?: string; value: boolean; disabled?: boolean; action: string; }
        | { type: "icon"; icon: string; size?: number; color?: "default" | "brand" | "danger" | "positive" | "muted" | string; active?: boolean; /** Not shown in settings. */ tooltip?: string; }
        /** Settings only. A click sends the icon path to `onAction`. */
        | { type: "icon_grid"; icons: readonly string[]; }
        | { type: "button"; id: string; label: string; tooltip?: string; icon?: string; image?: string; imageLight?: string; imageSize?: number; active?: boolean; color?: "default" | "brand" | "danger" | "positive" | "muted"; variant?: "primary" | "secondary" | "danger" | "danger_secondary" | "positive" | "critical-primary" | "critical-secondary"; size?: "small" | "medium"; disabled?: boolean; action: string; };

    interface CustomModalFooterButton {
        id?: string;
        label: string;
        variant?: "primary" | "secondary" | "danger" | "danger_secondary" | "positive" | "critical-primary" | "critical-secondary";
        icon?: string;
        disabled?: boolean;
        action: string;
    }

    interface CustomModalHandle {
        readonly id: number;
        readonly native: boolean;
        update(next: { title?: string; size?: "sm" | "md" | "lg" | "xl"; body?: UiNode; footer?: CustomModalFooterButton[]; }): boolean;
        close(): boolean;
    }

    interface ContextMenuChildItem {
        type?: "separator";
        separator?: boolean;
        id?: string;
        label?: string;
        danger?: boolean;
        disabled?: boolean;
        checked?: boolean;
        radio?: boolean;
        requires?: "guild" | "channel" | "user" | "message" | "message-deleted" | "message-history" | "message-edits" | "message-diff";
        children?: readonly ContextMenuChildItem[];
        onClick?: (event: UiClickEvent) => void;
    }

    interface ImageFrame {
        width: number;
        height: number;
        data: Uint8Array;
        delay: number;
    }

    /** What a context menu was opened on. */
    interface ContextMenuContext {
        navId: string;
        selectedText?: string;
        activityId?: string;
        applicationId?: string;
        roleId?: string;
        emojiId?: string;
        stickerId?: string;
        attachmentId?: string;
        messageId?: string;
        channelId?: string;
        guildId?: string;
        userId?: string;
    }

    /** A row as a patch sees it. Rows already in the menu carry `native`, they can be moved or removed but not changed. */
    interface ContextMenuRow extends ContextMenuChildItem {
        icon?: string;
        readonly native?: number;
    }

    /** The menu's rows in groups, a separator between each group. Push a group, or a row into a group, to add one. */
    type ContextMenuChildren = Array<ContextMenuRow[] | ContextMenuRow | null | undefined>;
    /** Runs once each time the menu opens, on the JS thread while Phoenix waits up to 100 ms. */
    type NavContextMenuPatchCallback = (children: ContextMenuChildren, context: ContextMenuContext) => void;
    type GlobalContextMenuPatchCallback = (navId: string, children: ContextMenuChildren, context: ContextMenuContext) => void;

    /** Merged over the row for one opening of the menu. */
    interface ContextMenuPatch {
        label?: string;
        icon?: string;
        danger?: boolean;
        checked?: boolean;
        radio?: boolean;
        children?: readonly ContextMenuChildItem[];
        onClick?: (event: UiClickEvent) => void;
    }

    interface ComponentOption<T = null> extends OptionBase<T> {
        type: "component";
        /** Makes the setting hold a value of this type in the store. */
        default?: T;
        render(): UiNode | null;
        onAction?(action: string, value?: string): void;
    }

    type Option = StringOption | NumberOption | BigIntOption | BooleanOption | SelectOption | SliderOption | CustomOption | ComponentOption<any>;
    type Options = Record<string, Option>;

    type OptionValue<O extends Option> =
        O extends StringOption ? string :
        O extends BigIntOption ? bigint :
        O extends NumberOption | SliderOption ? number :
        O extends BooleanOption ? boolean :
        O extends CustomOption<infer T> ? T :
        O extends { type: "component"; default: infer T; } ? T :
        O extends ComponentOption ? null :
        O extends { options: readonly { value: infer T; }[]; } ? T :
        never;

    interface Settings<D extends Options = Options, P extends object = {}> {
        readonly def: D;
        readonly store: { -readonly [K in keyof D]: OptionValue<D[K]>; } & P;
        readonly plain: { -readonly [K in keyof D]: OptionValue<D[K]>; } & P;
        readonly pluginName: string;
        withPrivateSettings<T extends object>(): Settings<D, T>;
    }

    /** Extra hidden, disabled or isValid for the settings that have them. */
    type SettingsChecks<D extends Options> = { [K in keyof D]?: Partial<Pick<OptionBase<any>, "hidden" | "disabled" | "isValid">>; };

    interface SettingsStore {
        readonly store: any;
        readonly plain: any;
        /** The plugin's own writes are heard at once, changes from elsewhere shortly after. */
        addChangeListener(path: string, callback: (value: any, path: string) => void): void;
        addPrefixChangeListener(path: string, callback: (value: any, path: string) => void): void;
        addGlobalChangeListener(callback: (root: any, path: string) => void): void;
        removeChangeListener(path: string, callback: (value: any, path: string) => void): void;
        removePrefixChangeListener(path: string, callback: (value: any, path: string) => void): void;
        removeGlobalChangeListener(callback: (root: any, path: string) => void): void;
        /** Calls this plugin's global listeners with the root and an empty path. */
        markAsChanged(): void;
    }

    type BackupType = "all" | "plugins" | "css" | "datastore";

    interface PluginInfo {
        readonly name: string;
        readonly description: string;
        readonly authors: readonly { readonly name: string; readonly id: string; }[];
        readonly tags: readonly string[];
        readonly required: boolean;
        readonly enabledByDefault: boolean;
        readonly requiresRestart: boolean;
        readonly started: boolean;
    }

    /** Event data is the raw gateway payload, not Discord's Flux shape. */
    type Listener = (data: any, event: string) => void | Promise<void>;
    /** Return new data to replace it, false to drop the event, nothing to leave it alone. Answer at once: a promise is ignored. */
    type Interceptor = (data: any, event: string) => unknown;

    interface Plugin extends Manifest {
        settings?: Settings<any>;
        /** Drawn under the description in the plugin's settings modal. */
        settingsTab?: "startupTimings" | SettingsTab | {
            render(): UiNode;
            onAction?(action: string, value?: string): void;
        };
        settingsAboutComponent?(): UiNode | null;
        onAboutAction?(action: string, value?: string): void;
        start?(): void | Promise<void>;
        stop?(): void;
        /** Runs after Discord has handled the event. "*" matches every event.
         * "equicord:notification" is sent with a MessageNotification when Phoenix notifies about a message.
         * "equicord:keydown" and "equicord:keyup" are sent with a KeyEvent, "equicord:modifiers" with Modifiers.
         * "equicord:wheel" is sent with a WheelEvent when the mouse wheel or a touchpad scrolls in a Phoenix window.
         * "equicord:mouseup" is sent with a MouseEvent when a mouse button goes up in a Phoenix window, and
         * "equicord:auxclick" right after it for every button but the left one.
         * "equicord:streamer-mode" is sent with { enabled: boolean } when streamer mode turns on or off.
         * "equicord:speaking" is sent with { userId: string, speakingFlags: number } when someone in your call, you
         * included, starts or stops speaking.
         * "equicord:draft-change" is sent with { channelId: string, draft: string } when a chat input's text changes.
         * "equicord:channel-select" is sent with { channelId: string, guildId: string | null } when Phoenix opens a channel.
         * "equicord:messages-loaded" is sent with { channelId: string } when a page of a channel's history lands. */
        gateway?: Record<string, Listener>;
        /** Runs before Discord sees the event. Keep it fast, it holds the event for at most 100 ms. */
        gatewayBefore?: Record<string, Interceptor>;
        /** Outbound gateway observers keyed by opcode name/number (e.g. "PRESENCE_UPDATE", "VOICE_STATE_UPDATE", "IDENTIFY", "*"). */
        gatewaySend?: Record<string, (data: any, frame: OutboundGatewayFrame) => void>;
        /** Outbound gateway interceptors keyed by opcode name/number. Return modified data, false to drop, or void. */
        gatewaySendBefore?: Record<string, (data: any, frame: OutboundGatewayFrame) => any | false>;
        /** Runs before a message is sent. Change message.content to rewrite it, return { cancel: true } to stop it. */
        onBeforeMessageSend?(channelId: string, message: Equicord.OutgoingMessage, options: Equicord.SendMessageOptions, props: Equicord.SendMessageProps): void | Equicord.Cancel | Promise<void | Equicord.Cancel>;
        audioProcessor?: Equicord.AudioProcessor;
        /** Runs before a message edit is saved. Change message.content to rewrite it, return { cancel: true } to stop it. */
        onBeforeMessageEdit?(channelId: string, messageId: string, message: Equicord.EditedMessage): void | Equicord.Cancel | Promise<void | Equicord.Cancel>;
        /** Runs on a left click on a message row. */
        onMessageClick?(message: Record<string, any>, channel: Record<string, any>, event: Equicord.MessageClickEvent): void;
        /** Renders an accessory for each message. Return null to skip that message. */
        renderMessageAccessory?: Equicord.MessageAccessoryFactory;
        /** Renders a decoration above each message. Return null to skip that message. */
        renderMessageDecoration?: Equicord.MessageDecorationFactory;
        /** Adds a button to the hover bar of each message. render returns null to skip that message. */
        messagePopoverButton?: { render: Equicord.MessagePopoverButtonFactory; icon?: string };
        /** Labelled quick actions shown in Kittycord Toolbox. A function is called again each time the toolbox opens. */
        toolboxActions?: Record<string, () => void> | (() => Record<string, () => void> | null | undefined);
        /** Runs before any Discord REST request is sent. Mutate request.body to rewrite JSON, return { cancel: true } to cancel. */
        onBeforeRestRequest?(request: Equicord.OutgoingRestRequest): void | Equicord.Cancel;
        /** Declarative slash commands registered automatically while the plugin is running. */
        commands?: readonly Equicord.SlashCommand[];
        /** Profile badges added while the plugin is running. */
        userProfileBadges?: readonly Equicord.ProfileBadge[];
        /** Shown after names in member lists and the DM list, see equicord.memberListDecorators. */
        renderMemberListDecorator?: Equicord.MemberListDecoratorFactory;
        /** Render an icon next to the nickname in a user profile. */
        renderNicknameIcon?: Equicord.NicknameIconFactory;
        /** Context menu patches by navId, see equicord.ui.contextMenus.addPatch. */
        contextMenus?: Record<string, Equicord.NavContextMenuPatchCallback>;
        headerBarButton?: Equicord.HeaderBarButtonData;
        /** Added near Member Since in user profiles. Higher priorities render first. */
        renderProfileSection?: { render: Equicord.ProfileSectionFactory; priority?: number; };
        /** Added after the profile sections. Higher priorities render first. */
        renderProfileCollection?: { render: Equicord.ProfileCollectionFactory; priority?: number; };
    }

    /** Values of equicord.commands.ApplicationCommandOptionType: SUB_COMMAND 1, STRING 3, INTEGER 4, BOOLEAN 5,
     * USER 6, CHANNEL 7, ROLE 8, MENTIONABLE 9, NUMBER 10, ATTACHMENT 11. */
    type ApplicationCommandOptionType = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11;
    /** Values of equicord.commands.ApplicationCommandInputType: BUILT_IN 0, BUILT_IN_TEXT 1. */
    type ApplicationCommandInputType = 0 | 1 | 2 | 3 | 4;

    interface CommandChoice {
        name: string;
        value: string | number;
        label?: string;
        displayName?: string;
    }

    interface CommandOption {
        name: string;
        displayName?: string;
        description: string;
        displayDescription?: string;
        type: ApplicationCommandOptionType;
        required?: boolean;
        choices?: CommandChoice[];
        /** The options of a SUB_COMMAND. */
        options?: CommandOption[];
        /** A SUB_COMMAND can have its own, the command's runs otherwise. */
        execute?: Command["execute"];
    }

    /** A number for INTEGER and NUMBER, a boolean for BOOLEAN, the id for USER, CHANNEL, ROLE and MENTIONABLE. */
    interface CloudUpload {
        id: string;
        filename: string;
        size: number;
        mimeType: string;
        isImage: boolean;
        isVideo: boolean;
        item: {
            file: {
                name: string;
                size: number;
                type: string;
                lastModified: number;
                bytes(): Promise<Uint8Array>;
                arrayBuffer(): Promise<ArrayBuffer>;
                text(): Promise<string>;
            };
            platform: number;
        };
    }

    interface CommandArgument {
        type: ApplicationCommandOptionType;
        name: string;
        value: any;
        focused: undefined;
        options: CommandArgument[];
    }

    interface CommandContext {
        /** Only { id } when equicord.stores does not know the channel. */
        channel: Record<string, any> & { id: string; };
        guild?: Record<string, any>;
        readonly messageReference?: OutgoingMessage["messageReference"];
    }

    type CommandReturnValue = void | { content: string; };

    /** Typed as `/name value value` or `/name option:value option:"two words"`. The last string option takes the rest
     * of the text. A choice matches its value or name. */
    interface Command {
        name: string;
        displayName?: string;
        description: string;
        displayDescription?: string;
        usage?: undefined;
        options?: CommandOption[];
        /** BUILT_IN_TEXT, the default, sends the content execute returns in place of the command. BUILT_IN ignores it. */
        inputType?: ApplicationCommandInputType;
        /** When this returns false the text is sent as a normal message. */
        predicate?(ctx: CommandContext): boolean;
        execute(args: CommandArgument[], ctx: CommandContext): CommandReturnValue | Promise<CommandReturnValue>;
    }

    interface TextCommandContext {
        readonly channelId: string;
        readonly content: string;
        readonly rawArgs: string;
        readonly args: readonly string[];
        readonly message: Equicord.OutgoingMessage;
    }

    type TextCommandResult = void | { content: string; } | { reply: string; } | { cancel: boolean; };

    /** A command that reads its own text. `usage` is shown in the command picker. */
    interface TextCommand {
        readonly name: string;
        readonly description?: string;
        readonly usage: string;
        readonly inputType?: ApplicationCommandInputType;
        execute(ctx: TextCommandContext): TextCommandResult | Promise<TextCommandResult>;
    }

    type SlashCommand = Command | TextCommand;

    interface CommandInfo {
        readonly plugin: string;
        readonly name: string;
        readonly description: string;
        readonly usage: string;
    }

    interface OutgoingRestRequest {
        readonly method: "GET" | "POST" | "PUT" | "DELETE" | "PATCH";
        readonly url: string;
        body: any;
    }

    interface OutgoingMessage extends EditedMessage {
        readonly tts?: boolean;
        readonly stickerIds?: string[];
        readonly messageReference?: { channel_id: string; message_id: string };
        nonce: string;
        /** Added to the flags Discord gets, such as 4096 for a silent message or 4 to hide embeds. */
        flags: number;
    }

    interface EditedMessage {
        readonly validNonShortcutEmojis: { id: string; name: string; originalName: string; animated: boolean; guildId?: string }[];
        readonly invalidEmojis: EditedMessage["validNonShortcutEmojis"];
        content: string;
    }

    interface SendMessageOptions {
        readonly uploads: readonly { id: string | number; filename: string; uploaded_filename?: string; description?: string }[];
        readonly command: unknown | null;
        readonly location: string;
        readonly stickerIds: string[];
        readonly stickers: string[];
        readonly messageReference?: OutgoingMessage["messageReference"];
        readonly channelId: string;
        readonly content: string;
    }

    interface SendMessageProps {
        readonly uploads: SendMessageOptions["uploads"];
        readonly hasStickers: boolean;
        readonly content: string;
        readonly channel: Record<string, any>;
    }

    interface MessageClickEvent {
        readonly target: { messageId: string; channelId: string };
        readonly defaultPrevented: boolean;
        readonly type: "click";
        readonly clientX: number;
        readonly clientY: number;
        readonly button: 0;
        /** The click count, 2 for a double click. */
        readonly detail: number;
        readonly ctrlKey: boolean;
        readonly altKey: boolean;
        readonly shiftKey: boolean;
        readonly metaKey: boolean;
        preventDefault(): void;
        stopPropagation(): void;
    }

    /** A cancelled send stays in the chat as a failed message. */
    interface Cancel {
        cancel: boolean;
    }

    interface RequestOptions {
        /** API path without the version, such as /users/@me. */
        url: string;
        query?: Record<string, string | number | boolean | null | undefined>;
        body?: Json;
        headers?: Record<string, string>;
    }

    interface Response<T = any> {
        status: number;
        ok: boolean;
        headers: Record<string, string>;
        body: T;
        text: string;
    }

    type Request = <T = any>(options: RequestOptions | string) => Promise<Response<T>>;

    type SurfaceId = "base" | "sidebar" | "guildBar" | "channelList" | "membersList" | "titleBar" | "headerBar" | "userArea";

    interface SurfaceElement {
        readonly id: string;
        readonly surface: SurfaceId;
        readonly nativeId?: string;
        contains(node: unknown): boolean;
        getBoundingClientRect(): Readonly<{
            x: number; y: number; width: number; height: number;
            top: number; left: number; right: number; bottom: number;
        }>;
    }

    interface SurfaceNativeEvent<Target, Type extends string> {
        readonly type: Type;
        readonly target: Target;
        readonly relatedTarget: Target | null;
        readonly cancelable: boolean;
        readonly defaultPrevented: boolean;
        composedPath(): Target[];
        preventDefault(): void;
        stopPropagation(): void;
    }

    interface SurfacePointerEvent {
        readonly type: "mousedown" | "mouseover" | "mouseout" | "mousemove" | "mouseenter" | "mouseleave";
        readonly nativeEvent: SurfaceNativeEvent<SurfaceElement, SurfacePointerEvent["type"]>;
        composedPath(): SurfaceElement[];
        readonly cancelable: boolean;
        readonly defaultPrevented: boolean;
        preventDefault(): void;
        stopPropagation(): void;
        isDefaultPrevented(): boolean;
        isPropagationStopped(): boolean;
        readonly clientX: number;
        readonly clientY: number;
        readonly button: number;
        readonly buttons: number;
        readonly detail: number;
        readonly ctrlKey: boolean;
        readonly altKey: boolean;
        readonly shiftKey: boolean;
        readonly metaKey: boolean;
        readonly currentTarget: SurfaceElement;
        readonly target: SurfaceElement;
        readonly relatedTarget: SurfaceElement | null;
    }

    interface SurfaceFocusTarget extends Partial<Omit<SurfaceElement, "id">> {
        readonly id: string;
    }

    interface SurfaceFocusEvent {
        readonly type: "focus" | "blur";
        readonly focusVisible: boolean;
        readonly nativeEvent: SurfaceNativeEvent<SurfaceFocusTarget, SurfaceFocusEvent["type"]>;
        composedPath(): SurfaceFocusTarget[];
        readonly cancelable: false;
        readonly defaultPrevented: false;
        preventDefault(): void;
        stopPropagation(): void;
        isDefaultPrevented(): false;
        isPropagationStopped(): boolean;
        readonly currentTarget: SurfaceElement;
        readonly target: SurfaceFocusTarget;
        readonly relatedTarget: SurfaceFocusTarget | null;
    }

    interface SurfaceProvidedProps {
        /** Native CSS declarations, using camelCase or kebab-case property names. */
        style?: Readonly<Record<string, string | number | undefined>>;
        ref?: (element: SurfaceElement | null) => void;
        onMouseDownCapture?: (event: SurfacePointerEvent) => void;
        onMouseOverCapture?: (event: SurfacePointerEvent) => void;
        onMouseOutCapture?: (event: SurfacePointerEvent) => void;
        /** Fires when the pointer enters this surface, including its descendants. */
        onMouseEnterCapture?: (event: SurfacePointerEvent) => void;
        /** Fires when the pointer leaves this surface and all of its descendants. */
        onMouseLeaveCapture?: (event: SurfacePointerEvent) => void;
        onMouseMoveCapture?: (event: SurfacePointerEvent) => void;
        onFocusCapture?: (event: SurfaceFocusEvent) => void;
        onBlurCapture?: (event: SurfaceFocusEvent) => void;
        [attribute: `data-${string}`]: string | undefined;
    }

    interface FetchInit {
        method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD";
        headers?: Record<string, string>;
        body?: string | ArrayBuffer | ArrayBufferView | URLSearchParams;
    }

    interface FetchResponse {
        readonly url: string;
        readonly redirected: boolean;
        readonly status: number;
        readonly ok: boolean;
        readonly headers: {
            get(name: string): string | null;
            has(name: string): boolean;
        };
        text(): Promise<string>;
        json<T = any>(): Promise<T>;
        bytes(): Promise<Uint8Array>;
        arrayBuffer(): Promise<ArrayBuffer>;
    }

    type SqlValue = null | number | string | { readonly base64: string; };

    interface SqlRows {
        readonly columns: string[];
        readonly rows: SqlValue[][];
    }

    enum AudioType {
        URL = "url",
        DATA = "data-uri",
        BLOB = "blob",
        PATH = "file-path",
        DISCORD = "discord",
        OTHER = "other",
    }

    interface PreprocessAudioData {
        audio: string;
        readonly type: AudioType;
        /** 0 to 100. */
        volume: number;
        /** 0.0625 to 16. */
        speed: number;
    }

    type AudioProcessor = (data: PreprocessAudioData) => void;

    interface AudioPlayerOptions {
        /** 0 to 100, 100 by default. */
        volume?: number;
        /** 0.0625 to 16, 1 by default. */
        speed?: number;
        /** Load now. Without persistent this lasts until the first playback ends. */
        preload?: boolean;
        /** Keep the audio loaded after it ends, until delete. */
        persistent?: boolean;
        onEnded?: () => void;
        onError?: (error: Error) => void;
    }

    interface AudioPlayer {
        audio: string;
        readonly type: AudioType;
        /** Null when nothing is loaded. */
        readonly duration: Promise<number> | null;
        time: Promise<number> | null;
        paused: Promise<boolean> | null;
        muted: Promise<boolean> | null;
        volume: number;
        speed: number;
        preload: boolean;
        persistent: boolean;
        load(): void;
        loop(): void;
        play(): void;
        pause(): void;
        stop(restart?: boolean): void;
        restart(): void;
        seek(time: number): void;
        mute(): void;
        unmute(): void;
        delete(): void;
    }

    interface MessageNotification {
        readonly channelId: string;
        readonly messageId: string;
        /** Whether Phoenix's window had focus. */
        readonly focused: boolean;
    }

    interface Modifiers {
        ctrl: boolean;
        alt: boolean;
        shift: boolean;
        /** The Windows or Command key. */
        meta: boolean;
    }

    /** A key going down or up in a focused Phoenix window. A before handler of "equicord:keydown" that returns false
     * keeps the key from Phoenix, so a text input does not type it either. Windows and Linux x64 only. */
    interface KeyEvent extends Modifiers {
        /** GPUI's lowercase name: "k", "1", "f9", "escape", "enter", "space", "backspace", "up", "pageup". */
        key: string;
        /** The text the key types with the held modifiers, like "K" for shift+k. */
        keyChar: string | null;
        textInputFocused?: boolean | null;
        /** Only on "equicord:keydown". True for an auto repeat. */
        repeat?: boolean;
    }

    /** A scroll in a Phoenix window, signed like the DOM: positive deltaY scrolls down. Windows and Linux x64 only. */
    interface WheelEvent extends Modifiers {
        deltaX: number;
        deltaY: number;
        /** 0 for pixels, 1 for lines, as in the DOM. */
        deltaMode: 0 | 1;
    }

    /** A mouse button going up in a Phoenix window, numbered like the DOM. A before handler of "equicord:mouseup" or
     * "equicord:auxclick" that returns false keeps the release from Phoenix. Windows and Linux x64 only. */
    interface MouseEvent extends Modifiers {
        /** 0 left, 1 middle, 2 right, 3 back, 4 forward. */
        button: 0 | 1 | 2 | 3 | 4;
        /** The buttons still held, 1 left, 2 right, 4 middle, 8 back, 16 forward. */
        buttons: number;
        /** Logical pixels from the window's top left. */
        clientX: number;
        clientY: number;
        /** The click count. */
        detail: number;
    }

    /** Rust functions registered with plugins::natives. Missing when the patch behind one failed. */
    interface Natives {
        setSilentTyping?(enabled: boolean, checkChannel?: boolean): void;
        /** Opens a channel in Phoenix's window, at a message when one is given. Leave guildId out for DMs. */
        openChannel?(channelId: string, guildId?: string | null, messageId?: string | null): boolean;
        /** Whether the anonymise button is on for each upload the composer shows, in the order the message sends them. */
        anonymisedUploads?(): boolean[];
        /** Whether your camera is on, null before Phoenix has a voice client. */
        selfVideo?(): boolean | null;
        /** Turns your camera on or off the way Phoenix's Toggle Camera keybind does. False when it can't. */
        toggleSelfVideo?(): boolean;
        showToast?(text: string, kind?: number | "info" | "success" | "warning" | "danger" | "critical"): void;
        speak?(text: string, rate?: number, volume?: number, voice?: string): void;
        openExternal?(url: string): void;
        spawnMpv?(url: string): boolean;
        downloadToDownloads?(url: string, filename?: string): boolean;
        showItemInFolder?(path: string): boolean;
        copyToClipboard?(text: string): boolean;
        readClipboard?(): string;
        toggleDevTools?(): boolean;
        resolveTimeZone?(zone?: string, ms?: number): {
            valid: boolean;
            timeZone?: string;
            offsetSeconds?: number;
            abbreviation?: string;
        };
        getSpotifyState?(): {
            service: string;
            id: string;
            name: string;
            artist: string;
            album?: string;
            link?: string;
            isPlaying: boolean;
            positionMs: number;
            durationMs: number;
            shuffling?: boolean;
            repeating?: boolean;
        } | null;
        setMusicLyrics?(data: { trackId: string; line: string } | null): boolean;
        setExternalMusicState?(data: {
            service: string;
            id: string;
            name: string;
            artist: string;
            album?: string;
            link?: string;
            isPlaying: boolean;
            positionMs: number;
            durationMs: number;
            shuffling?: boolean;
            repeating?: boolean;
        } | null): boolean;
        /** Turns Phoenix's mic test loopback on or off. False where it can't run, as on Linux. */
        setMicLoopback?(enabled: boolean): boolean;
        /** Whether streamer mode is on, null before the account is ready. */
        streamerMode?(): boolean | null;
        /** Turns streamer mode on or off the way Phoenix's settings toggle does. */
        setStreamerMode?(enabled: boolean): boolean;
        /** Adds, replaces or with null removes your activity under `id`. It goes out with Phoenix's own activities in
         * every presence update. */
        setLocalActivity?(id: string, activity: Record<string, any> | null): boolean;
        /** Rounds relative times like "3 days ago" down instead of to the nearest unit. */
        setRelativeTimeFloor?(enabled: boolean): boolean;
        /** The team members the DM header tag names, each with a user id and the label to show. An empty list turns the tag off. */
        setDmTeamTag?(team: { id: string; label: string; }[]): void;
        /** Your own self mute and self deafen settings, null before Phoenix has a voice client. `equicord.gateway.on`
         * gets `equicord:self-voice-state` with the same object when either changes. */
        selfVoiceState?(): { mute: boolean; deaf: boolean } | null;
        /** Toggles self mute or self deafen the way Phoenix's keybinds do. False when it can't. */
        toggleSelfMute?(): boolean;
        toggleSelfDeaf?(): boolean;
        listPluginSettings?(): Record<string, string[]>;
        getDebugInfo?(): {
            equicordVersion: string;
            gitHash: string;
            os: string;
            arch: string;
            exe: string;
            totalPlugins: number;
            enabledCount: number;
            enabledPlugins: string[];
            userplugins: string[];
            extensionCounts: Record<string, number>;
            badgeCount: number;
            noticeCount: number;
            styleCount: number;
            commandCount: number;
            summary: string;
        };
        /** Restarts Phoenix the way the Restart buttons in Equicord's settings do. */
        relaunch?(): void;
    }

    type DataStoreKey = string | number | Date | DataStoreKey[];

    interface DataStoreHandle {
        get<T = any>(key: DataStoreKey, customStore?: DataStoreHandle): Promise<T | undefined>;
        set(key: DataStoreKey, value: any, customStore?: DataStoreHandle): Promise<void>;
        getMany<T = any>(keys: DataStoreKey[], customStore?: DataStoreHandle): Promise<(T | undefined)[]>;
        setMany(entries: [DataStoreKey, any][], customStore?: DataStoreHandle): Promise<void>;
        update<T = any>(key: DataStoreKey, updater: (oldValue: T | undefined) => T | Promise<T>, customStore?: DataStoreHandle): Promise<void>;
        del(key: DataStoreKey, customStore?: DataStoreHandle): Promise<void>;
        delMany(keys: DataStoreKey[], customStore?: DataStoreHandle): Promise<void>;
        clear(customStore?: DataStoreHandle): Promise<void>;
        keys<K extends DataStoreKey = string>(customStore?: DataStoreHandle): Promise<K[]>;
        values<T = any>(customStore?: DataStoreHandle): Promise<T[]>;
        entries<T = any, K extends DataStoreKey = string>(customStore?: DataStoreHandle): Promise<[K, T][]>;
    }

    interface NotificationData {
        title?: string;
        body?: string;
        icon?: string;
        image?: string;
        color?: string;
        noPersist?: boolean;
        permanent?: boolean;
        dismissOnClick?: boolean;
        /** Stacks the card in a screen corner beside other toasts instead of the queue. Never a desktop notification. */
        toast?: NotificationToast;
        onClick?(): void;
        /** Not called for desktop notifications. */
        onClose?(): void;
    }

    interface NotificationToast {
        /** Default "bottom-left". */
        position?: "top-left" | "top-right" | "bottom-left" | "bottom-right";
        /** 0 to 1, default 1. */
        opacity?: number;
        /** Milliseconds, 0 keeps it open. Default the notification timeout setting. */
        timeout?: number;
        /** Most toasts in this corner, the oldest close first. Default 3. */
        limit?: number;
    }

    interface NotificationLogEntry {
        readonly id: string;
        readonly title: string;
        readonly body: string;
        readonly timestamp: number;
        readonly icon?: string;
        readonly image?: string;
        readonly color?: string;
    }

    interface BadgeMouseEvent {
        readonly type: "click" | "contextmenu";
        readonly clientX: number;
        readonly clientY: number;
        readonly button: number;
        readonly detail: number;
        readonly ctrlKey: boolean;
        readonly altKey: boolean;
        readonly shiftKey: boolean;
        readonly metaKey: boolean;
        preventDefault(): void;
        stopPropagation(): void;
    }

    interface BadgeUserArgs {
        userId: string;
        guildId: string;
    }

    interface ProfileBadge {
        id: string;
        /** The tooltip. */
        description?: string;
        iconSrc?: string;
        link?: string;
        position?: 0 | 1;
        key?: string;
        name?: string;
        detail?: string;
        infoLabel?: string;
        largeIconSrc?: string;
        /** ISO date. */
        obtainedAt?: string;
        rarity?: 1 | 2 | 3 | 5;
        style?: "round";
        contextMenu?: "copy";
        onClick?(event: BadgeMouseEvent, props: ProfileBadge & BadgeUserArgs): void;
        onContextMenu?(event: BadgeMouseEvent, props: ProfileBadge & BadgeUserArgs): void;
        shouldShow?(args: BadgeUserArgs): boolean;
        /** Returns the badges to show instead of this one. */
        getBadges?(args: BadgeUserArgs): ProfileBadge[];
        readonly owner?: string;
        readonly source?: string;
    }

    interface DecoratorProps {
        type: "guild" | "dm";
        /** Missing in a group DM's list item. Only has an id when the user is not known yet. */
        user?: any;
        /** only present when this is a DM list item */
        channel?: any;
        /** only present when this is a guild list item */
        isOwner?: boolean;
        /** The server of a guild list item, missing in a group DM's member list. */
        guildId?: string;
    }

    interface MemberListDecoration {
        /** One of Phoenix's icon paths, e.g. "icons/GameController.svg", or an https URL. */
        icon?: string;
        /** Width of the icon, 8 to 24. Default: 16. */
        size?: number;
        text?: string;
        /** A CSS color, or "default", "brand", "danger", "positive" or "muted" (the default). */
        color?: string;
        /** Makes it a pill of this color. */
        background?: string;
        tooltip?: string;
        onClick?(): void;
    }

    type MemberListDecoratorFactory = (props: DecoratorProps) => MemberListDecoration | readonly (MemberListDecoration | null | undefined | false)[] | null | undefined | false;

    interface CloudStatus {
        readonly authenticated: boolean;
        readonly settingsSync: boolean;
        readonly direction: string;
        readonly url: string;
        readonly busy: boolean;
    }

    interface OutboundGatewayFrame {
        readonly op: number;
        readonly name: string;
        d: any;
    }

    interface UiExtensionEntry {
        readonly slot: string;
        readonly target: string;
        readonly id: string;
        readonly owner: string;
        readonly meta: Record<string, any>;
    }

    interface UiClickEvent {
        slot: string;
        owner: string;
        id: string;
        label?: string;
        target?: string;
        action?: string;
        value?: string;
        /** The menu item that was clicked. */
        item?: string;
        messageId?: string;
        channelId?: string;
        guildId?: string;
        userId?: string;
        /** Set on clicks of context menu rows, chat bar buttons and message buttons. Always false off Windows for now. */
        shiftKey?: boolean;
        ctrlKey?: boolean;
        altKey?: boolean;
        metaKey?: boolean;
    }

    interface UiSlotMeta {
        label?: string;
        text?: string;
        tooltip?: string;
        /** Real bundled Phoenix icon path, e.g. "icons/GameController.svg". */
        icon?: string;
        /** Visual active/toggled state for icon buttons and labeled buttons. */
        active?: boolean;
        /** Semantic Discord tint: "default", "brand", "danger", "positive", or "muted". */
        color?: "default" | "brand" | "danger" | "positive" | "muted" | string;
        /** Force rendering label text alongside the icon in icon-only toolbar slots. */
        showLabel?: boolean;
        /** Force rendering icon-only in text-oriented slots (message_decoration, message_accessory, member_list, profile_section). */
        iconOnly?: boolean;
        /** Context-menu danger styling shorthand (equivalent to color: "danger"). */
        danger?: boolean;
        /** headerBar: the title bar ("headerbar", the default) or the channel toolbar ("channeltoolbar"). */
        location?: "headerbar" | "channeltoolbar" | "roles";
        /** chatBox: only the main chat ("main"), or the main chat and the thread sidebar ("any"). Every composer when unset. */
        chat?: "main" | "any";
        chatBarButtonWrapper?: { open: boolean; priority?: number; hideWhenDisabled?: boolean; };
        /** userArea: colors the icon like a muted button (redGlow) or in Discord's warning orange (orangeGlow). */
        redGlow?: boolean;
        orangeGlow?: boolean;
        disabled?: boolean;
        slash?: boolean;
        contextMenu?: boolean;
        auxClick?: boolean;
        /** serverList: under Home ("above", the default), at the top of the servers ("in") or over Add a Server ("below"). */
        position?: "above" | "in" | "below";
        /** serverList: higher comes first. */
        priority?: number;
        /** serverList: defaults to 20. */
        iconSize?: number;
        /** serverList: a count, or text, in a pill over the icon's corner. */
        badge?: number | string;
        badgeColor?: string;
        badgeTextColor?: string;
        /** serverList: the pill left of the icon, full height when selected, a dot when unread. */
        selected?: boolean;
        unread?: boolean;
        /** serverList: defaults to true. */
        showPill?: boolean;
        /** serverList: does nothing, Phoenix's own icons do not move when pressed. */
        nudgeOnClick?: boolean;
        /** serverList: an https image drawn in place of the icon. */
        imageUrl?: string;
        node?: UiNode;
        /** headerBar: a panel drawn under the button until it is set to null. Its controls click like the button with their action. */
        popout?: UiNode | null;
        onClick?: (event: UiClickEvent) => void;
        onContextMenu?: (event: UiClickEvent) => void;
        /** serverList: the press, before the click. */
        onMouseDown?: (event: UiClickEvent) => void;
        /** serverList. */
        onMouseEnter?: (event: UiClickEvent) => void;
        onMouseLeave?: (event: UiClickEvent) => void;
        /** chatBox: a middle click. */
        onAuxClick?: (event: UiClickEvent) => void;
        onAction?: (event: UiClickEvent & { action?: string }) => void;
        [k: string]: any;
    }

    interface UiMenuItem {
        id: string;
        label: string;
        /** Makes it a checkbox item. Clicking one keeps the menu open. */
        checked?: boolean;
        disabled?: boolean;
        dontCloseOnAction?: boolean;
        action?: (event: UiClickEvent) => void;
    }

    interface UiSlotRegistry {
        add(id: string, meta?: UiSlotMeta, target?: string): () => void;
        update(id: string, patch: Omit<UiSlotMeta, "onClick">, target?: string): boolean;
        remove(id: string, target?: string): boolean;
        list(target?: string): UiExtensionEntry[];
        /** userArea, headerBar and serverList: opens a menu at the button. A function is asked again after a click that keeps the menu open. */
        openMenu(id: string, items: UiMenuItem[] | (() => UiMenuItem[]), target?: string): boolean;
    }

    type NoticeColor = "DEFAULT" | "NEUTRAL" | "BRAND" | "WARNING" | "DANGER" | "INFO" | "STREAMER_MODE" | "CUSTOM" | "SPOTIFY" | "PREMIUM_TIER_0" | "PREMIUM_TIER_1" | "PREMIUM_TIER_2";

    interface NoticeCallbackArgs {
        readonly event: { readonly id: string; readonly owner: string; readonly color: string; };
        dismiss(): void;
    }

    interface MessageAccessoryProps {
        readonly channelId: string;
        readonly messageId: string;
        readonly message: Readonly<{ id: string; channel_id: string; [key: string]: any }>;
        readonly channel?: Readonly<Record<string, any>>;
    }

    type MessageAccessoryResult = UiNode | readonly UiNode[] | string | number | boolean | null | undefined;
    type MessageAccessoryFactory = (props: MessageAccessoryProps, show: (node: MessageAccessoryResult) => void) => MessageAccessoryResult | Promise<MessageAccessoryResult>;

    interface MessageAccessoryRegistry extends UiSlotRegistry {
        addMessageAccessory(id: string, render: MessageAccessoryFactory, position?: number, onAction?: UiSlotMeta["onAction"]): void;
        removeMessageAccessory(id: string): void;
    }

    interface MessageDecorationProps {
        readonly author: Readonly<{ nick: string; iconRoleId: string; guildMemberAvatar: string; colorRoleName: string; colorString: string }>;
        readonly channel?: Readonly<Record<string, any>>;
        /** Always false. */
        readonly compact: boolean;
        readonly decorations: readonly [null, readonly UiNode[]];
        readonly message: Readonly<{ id: string; channel_id: string; [key: string]: any }>;
    }

    type MessageDecorationFactory = (props: MessageDecorationProps) => UiNode | readonly UiNode[] | string | number | boolean | null | undefined;

    interface MessageDecorationRegistry extends UiSlotRegistry {
        addMessageDecoration(id: string, render: MessageDecorationFactory): void;
        removeMessageDecoration(id: string): boolean;
        /** Asks again for the messages of a user, or for all of them, when what a decoration reads has changed. */
        refresh(userId?: string): void;
    }

    interface MessagePopoverButtonItem {
        label: string;
        /** A bundled icon path, such as "icons/Language.svg". */
        icon?: string;
        ariaLabel?: string;
        dangerous?: boolean;
        disabled?: boolean;
        separator?: boolean;
        tooltipText?: string;
        onClick?: (event: UiClickEvent) => void;
        onContextMenu?: (event: UiClickEvent) => void;
        onTooltipShow?: () => void;
        onTooltipHide?: () => void;
        [key: string]: any;
    }

    type MessagePopoverButtonFactory = (message: Readonly<{ id: string; channel_id: string; [key: string]: any }>) => MessagePopoverButtonItem | null | undefined;

    interface MessagePopoverRegistry extends UiSlotRegistry {
        /** icon is shown in the plugin UI elements list. */
        addMessagePopoverButton(id: string, render: MessagePopoverButtonFactory, icon?: string): void;
        removeMessagePopoverButton(id: string): boolean;
    }

    interface NicknameIconProps {
        readonly userId: string;
    }

    type NicknameIcon = UiNode | readonly NicknameIcon[] | string | number | boolean | null | undefined;
    type NicknameIconFactory = (props: NicknameIconProps) => NicknameIcon | Promise<NicknameIcon>;

    /** Returns the button, or null to hide it. Called when added and again at most once a second while the bar is drawn. */
    type HeaderBarButtonFactory = () => UiSlotMeta | null | undefined;

    interface HeaderBarButtonData {
        render: HeaderBarButtonFactory;
        icon?: string;
        priority?: number;
        location?: "headerbar" | "channeltoolbar";
    }

    interface HeaderBarRegistry extends UiSlotRegistry {
        /** Lower priorities come first. Takes the meta of a static button in place of a factory too. */
        addHeaderBarButton(id: string, render: HeaderBarButtonFactory | UiSlotMeta, priority?: number): () => void;
        addChannelToolbarButton(id: string, render: HeaderBarButtonFactory | UiSlotMeta, priority?: number): () => void;
    }

    interface NicknameIconRegistry extends UiSlotRegistry {
        /** Higher priorities render first. The default is zero. */
        addNicknameIcon(id: string, render: NicknameIconFactory, priority?: number): void;
        removeNicknameIcon(id: string): boolean;
    }

    interface ProfileSectionProps {
        readonly userId: string;
        readonly isSideBar: boolean;
    }

    type ProfileSection = UiNode | readonly ProfileSection[] | string | number | boolean | null | undefined;
    type ProfileSectionFactory = (props: ProfileSectionProps) => ProfileSection | Promise<ProfileSection>;

    interface ProfileSectionRegistry extends UiSlotRegistry {
        /** Higher priorities render first. The default is zero. */
        addProfileSection(id: string, render: ProfileSectionFactory, priority?: number): void;
        addProfileSection(id: string, meta?: UiSlotMeta, target?: string): () => void;
        removeProfileSection(id: string, target?: string): boolean;
    }

    interface ProfileCollectionProps {
        readonly user: Record<string, any> & { readonly id: string; };
        readonly isSideBar: boolean;
    }

    type ProfileCollectionFactory = (props: ProfileCollectionProps) => ProfileSection | Promise<ProfileSection>;

    interface ProfileCollectionRegistry {
        /** Higher priorities render first. The default is zero. */
        addProfileCollection(id: string, render: ProfileCollectionFactory, priority?: number): void;
        removeProfileCollection(id: string): boolean;
    }

    interface AppNotice {
        readonly id: string;
        readonly owner: string;
        readonly color: string;
        readonly message: string;
        readonly buttonText: string;
    }

    interface PluginStylesheet {
        readonly owner: string;
        readonly id: string;
        readonly css: string;
        readonly enabled: boolean;
    }
}

declare const equicord: {
    readonly name: string;
    readonly manifest: Equicord.Manifest;
    readonly OptionType: {
        readonly STRING: "string";
        readonly NUMBER: "number";
        readonly BIGINT: "bigint";
        readonly BOOLEAN: "boolean";
        readonly SELECT: "select";
        readonly SLIDER: "slider";
        readonly CUSTOM: "custom";
        readonly COMPONENT: "component";
    };
    openSettingsTab(): boolean;
    refreshSettingsTab(): void;
    iconNames(): string[];
    definePlugin(plugin: Equicord.Plugin): void;
    definePluginSettings<const D extends Equicord.Options>(def: D, checks?: Equicord.SettingsChecks<D>): Equicord.Settings<D>;
    /** Equicord's @api/Settings: every setting, like Settings.plugins.NoTrack.enabled. */
    readonly Settings: any;
    /** Like Settings, but what is written is saved without telling listeners. */
    readonly PlainSettings: any;
    readonly SettingsStore: Equicord.SettingsStore;
    migratePluginSettings(name: string, ...oldNames: string[]): void;
    migrateSettingFromStorage(key: string, storageKey: string, accepts: (value: unknown) => boolean): void;
    migratePluginSetting(pluginName: string, newSetting: string, oldSetting: string): void;
    migratePluginToSettings(deleteOldSettings: boolean, newName: string, oldName: string, ...settingNames: string[]): void;
    migrateSettingToPlugin(newName: string, oldName: string, settingName: string): void;
    migrateSettingsFromPlugin(newPlugin: string, oldPlugin: string, ...settings: string[]): void;
    migrateOldSettingToNewPlugin(newPlugin: string, newSetting: string, oldPlugin: string, oldSetting: string): void;
    /** Equicord's @api/SettingsSync. The cloud calls also report what happened in a notification. */
    readonly settingsSync: {
        /** With cloud, an "all" backup without settings is taken too. */
        importSettings(data: string, type?: Equicord.BackupType, cloud?: boolean): Promise<void>;
        exportSettings(options?: { syncDataStore?: boolean; type?: Equicord.BackupType; minify?: boolean; }): Promise<string>;
        /** Asks where to save it. */
        downloadSettingsBackup(type?: Equicord.BackupType, options?: { minify?: boolean; }): Promise<void>;
        /** Asks for the file to import. */
        uploadSettingsBackup(type?: Equicord.BackupType, showToast?: boolean): Promise<void>;
        status(): Equicord.CloudStatus;
        getCloudUrl(): URL;
        /** Always true, the cloud is reached from Rust and no CSP applies. */
        checkCloudUrlCsp(): Promise<boolean>;
        /** Changes not yet pushed go up at the next start. */
        areLocalSettingsDirty(): boolean;
        markLocalSettingsDirty(): void;
        markLocalSettingsClean(): void;
        authorizeCloud(): Promise<void>;
        deauthorizeCloud(): Promise<void>;
        /** Only a manual push notifies that it worked. */
        putCloudSettings(manual?: boolean): Promise<void>;
        /** True when it applied something. Without force, only what is newer in the cloud is applied. */
        getCloudSettings(shouldNotify?: boolean, force?: boolean): Promise<boolean>;
        deleteCloudSettings(): Promise<void>;
        eraseAllCloudData(): Promise<void>;
        /** This account's cloud secret. */
        getAuthorization(): Promise<string | undefined>;
        /** The Authorization header for the cloud. */
        getCloudAuth(): Promise<string | undefined>;
        getCloudSyncDirection(): string;
        setCloudSyncDirection(direction: "push" | "pull" | "both" | "manual"): void;
        shouldCloudSync(direction: "push" | "pull"): boolean;
    };
    /** Equicord's @api/PluginManager. Plugins start and stop with their enabled setting. */
    readonly PluginManager: {
        readonly plugins: Readonly<Record<string, Equicord.PluginInfo>>;
        isPluginEnabled(name: string): boolean;
        isPluginRequired(name: string): boolean;
        pluginRequiresRestart(plugin: { requiresRestart?: boolean; }): boolean;
        /** Enables the plugin, false when it already runs. */
        startPlugin(plugin: string | { name: string; }): boolean;
        /** Disables the plugin, false when it is not running or required. */
        stopPlugin(plugin: string | { name: string; }): boolean;
        /** No plugin here has dependencies, so nothing is started. */
        startDependenciesRecursive(plugin: unknown): { restartNeeded: boolean; failures: string[]; };
        isSettingHidden(settings: Equicord.Settings<any>, setting: Equicord.Option): boolean;
        isSettingDisabled(settings: Equicord.Settings<any>, setting: Equicord.Option): boolean;
        hasAnyVisibleSettings(plugin: { settings?: Equicord.Settings<any>; }): boolean;
    };
    readonly log: {
        info(...args: unknown[]): void;
        warn(...args: unknown[]): void;
        error(...args: unknown[]): void;
    };
    readonly tweaks: {
        set(name: Equicord.TweakName, value?: boolean): boolean;
        unset(name: Equicord.TweakName): void;
    };
    readonly storage: {
        get<T = any>(key: string, fallback?: T): T;
        set(key: string, value: Equicord.Json): void;
        delete(key: string): void;
    };
    /** Persistent file-backed key-value store matching Equicord's @api/DataStore. */
    readonly dataStore: Equicord.DataStoreHandle & {
        createStore(dbName: string, storeName: string): Equicord.DataStoreHandle;
    };
    /** Rich notifications with persistent Notification Log. */
    readonly notifications: {
        show(data: string | Equicord.NotificationData): void;
        openLog(): void;
        getLog(): Equicord.NotificationLogEntry[];
        delete(id: string): boolean;
        clear(): void;
    };
    /** Profile badge registry (donor, contributor, and plugin badges). */
    readonly badges: {
        readonly BadgePosition: { readonly START: 0; readonly END: 1; };
        readonly BadgeRarity: { readonly COMMON: 1; readonly RARE: 2; readonly EPIC: 3; readonly MYTHIC: 5; };
        addProfileBadge(badge: Equicord.ProfileBadge): void;
        removeProfileBadge(badge: Equicord.ProfileBadge): boolean;
        /** The badges a profile shows, in their order. Badges with shouldShow or getBadges are there once their plugin answered. */
        get(userId: string, guildId?: string): Equicord.ProfileBadge[];
        list(): Equicord.ProfileBadge[];
    };
    /** Equicord's @api/MemberListDecorators: icons and text after names in member lists and the DM list. */
    readonly memberListDecorators: {
        /** render is asked when a row shows, at most once a second for each row, and its answer shows right after. A promise is ignored. */
        addMemberListDecorator(identifier: string, render: Equicord.MemberListDecoratorFactory, onlyIn?: "guilds" | "dms"): void;
        removeMemberListDecorator(identifier: string): void;
        /** Asks again for the rows of a user, or for all of them, when what a decorator reads has changed. */
        refresh(userId?: string): void;
    };
    /** Unified generic UI extension points registry (context menus, message/chat/header/user-area slots). */
    readonly SurfaceClasses: {
        isAvailable(surface?: Equicord.SurfaceId): boolean;
        addSurfacePropsProvider(surface: Equicord.SurfaceId, provider: () => Equicord.SurfaceProvidedProps | undefined): () => void;
        notifySurfaceClassesChanged(surface: Equicord.SurfaceId): void;
        getSurfaceData(surface: Equicord.SurfaceId): Readonly<Record<string, string>>;
    };
    readonly log: {
        info(...args: unknown[]): void;
        warn(...args: unknown[]): void;
        error(...args: unknown[]): void;
    };
    readonly storage: {
        get<T = any>(key: string, fallback?: T): T;
        set(key: string, value: Equicord.Json): void;
        delete(key: string): void;
    };
    /** Rich notifications with persistent Notification Log. */
    readonly notifications: {
        show(data: string | Equicord.NotificationData): void;
        getLog(): Equicord.NotificationLogEntry[];
        delete(id: string): boolean;
        clear(): void;
    };
    /** Cloud sync status and manual triggers. */
    readonly cloud: {
        status(): Equicord.CloudStatus;
        push(): void;
        pull(): void;
    };
    /** Unified generic UI extension points registry (context menus, message/chat/header/user-area slots). */
    readonly ui: {
        readonly contextMenus: {
            add(navId: string, item: {
                id?: string;
                label: string;
                subtext?: string;
                icon?: string;
                color?: "danger" | `#${string}`;
                danger?: boolean;
                disabled?: boolean;
                checked?: boolean;
                radio?: boolean;
                after?: string | readonly string[];
                before?: string | readonly string[];
                separatorBefore?: boolean;
                requires?: "guild" | "channel" | "user" | "message" | "message-deleted" | "message-history" | "message-edits" | "message-diff";
                labelWhenDiffDisabled?: string;
                nativeIcon?: "history" | "eye";
                children?: readonly Equicord.ContextMenuChildItem[];
                onClick?: (event: Equicord.UiClickEvent) => void;
                /** Asked once each time the menu opens, on the JS thread while Phoenix waits up to 100 ms. Null hides the row. */
                render?: (context: Equicord.ContextMenuContext) => Equicord.ContextMenuPatch | null | undefined | false;
                [k: string]: any;
            }): () => void;
            update(navId: string, id: string, patch: {
                label?: string;
                subtext?: string;
                icon?: string;
                danger?: boolean;
                disabled?: boolean;
                checked?: boolean;
                children?: readonly Equicord.ContextMenuChildItem[];
                [k: string]: any;
            }): boolean;
            remove(navId: string, id: string): boolean;
            list(navId?: string): Equicord.UiExtensionEntry[];
            addPatch(navId: string | readonly string[], patch: Equicord.NavContextMenuPatchCallback): void;
            removePatch(navId: string, patch: Equicord.NavContextMenuPatchCallback): boolean;
            removePatch(navId: readonly string[], patch: Equicord.NavContextMenuPatchCallback): boolean[];
            addGlobalPatch(patch: Equicord.GlobalContextMenuPatchCallback): void;
            removeGlobalPatch(patch: Equicord.GlobalContextMenuPatchCallback): boolean;
            /** The group that holds a row with one of these ids, searching submenus too. */
            findGroupChildrenByChildId(
                id: string | readonly string[],
                children: readonly unknown[],
                matchSubstring?: boolean,
            ): Equicord.ContextMenuRow[] | null;
        };
        readonly messageDecorations: Equicord.MessageDecorationRegistry;
        readonly messageAccessories: Equicord.MessageAccessoryRegistry;
        readonly messagePopover: Equicord.MessagePopoverRegistry;
        /** Buttons in the native composer action row. */
        readonly chatBox: Equicord.UiSlotRegistry;
        readonly expressionPicker: Equicord.UiSlotRegistry;
        readonly gifPicker: Equicord.UiSlotRegistry;
        /** @deprecated Use chatBox. */
        readonly chatButtons: Equicord.UiSlotRegistry;
        readonly userArea: Equicord.UiSlotRegistry;
        readonly overlay: {
            viewport(): { width: number; height: number; x: number; y: number } | null;
            draw(items: Equicord.OverlayItem[]): boolean;
        };
        readonly headerBar: Equicord.HeaderBarRegistry;
        readonly memberList: Equicord.UiSlotRegistry;
        readonly serverList: Equicord.UiSlotRegistry;
        readonly nicknameIcons: Equicord.NicknameIconRegistry;
        readonly profileSections: Equicord.ProfileSectionRegistry;
        readonly profileCollections: Equicord.ProfileCollectionRegistry;
        readonly modals: {
            alert(title: string | { title: string; body?: string; message?: string; }, body?: string): boolean;
            confirm(options: string | { title?: string; body?: string; message?: string; confirmText?: string; onConfirm?: (event: { id: number; owner: string; }) => void; }): { id: number; native: boolean; };
            open(options: {
                title?: string;
                size?: "sm" | "md" | "lg" | "xl";
                body: Equicord.UiNode;
                footer?: readonly Equicord.CustomModalFooterButton[];
                onAction?: (action: string, value?: string) => void;
                onClose?: () => void;
            }): Equicord.CustomModalHandle;
            open(options: string | { title?: string; body?: string; message?: string; confirmText?: string; onConfirm?: (event: { id: number; owner: string; }) => void; }): boolean | { id: number; native: boolean; };
        };
        list(slot?: string, target?: string): Equicord.UiExtensionEntry[];
        counts(): Record<string, number>;
        setHidden(slot: string, id: string, hidden: boolean, owner?: string): boolean;
        redraw(): void;
    };
    /** Global app notice banner queue (@api/Notices). */
    readonly notices: {
        readonly NoticeColors: { readonly [K in Equicord.NoticeColor]: K; };
        /** The button calls callback, which has to dismiss the notice itself. Without one the button dismisses it. */
        show(notice: {
            id?: string;
            message: string;
            buttonText?: string;
            color?: Equicord.NoticeColor;
            callback?(args: Equicord.NoticeCallbackArgs): void;
        }): string;
        show(message: string, buttonText?: string, callback?: (args: Equicord.NoticeCallbackArgs) => void): string;
        pop(): Equicord.AppNotice | undefined;
        /** Without a notice it dismisses the current one. */
        dismiss(notice?: string | { id: string; }): boolean;
        current(): Equicord.AppNotice | undefined;
        list(): Equicord.AppNotice[];
    };
    /** QuickCSS, local themes, and plugin stylesheet registry (@api/Styles + @api/Themes). */
    readonly styles: {
        getQuickCss(): string;
        setQuickCss(css: string): void;
        listThemes(): string[];
        readTheme(name: string): string;
        writeTheme(name: string, css: string): void;
        deleteTheme(name: string): void;
        register(id: string, css: string): () => void;
        setEnabled(id: string, enabled: boolean): boolean;
        unregister(id: string): boolean;
        list(): Equicord.PluginStylesheet[];
        /** Fires when the applied themes may have changed. Returns an unsubscribe function. */
        onThemeChange(handler: () => void): () => void;
    };
    /** Shared live Discord client state hydrated once in Rust from Gateway events. */
    readonly stores: {
        sql(query: string, args?: readonly (string | number | null)[]): Promise<Equicord.SqlRows>;
        me(): Record<string, any> | undefined;
        status(): { status: string; activities: any[]; };
        user(id: string): Record<string, any> | undefined;
        guild(id: string): Record<string, any> | undefined;
        guilds(): Record<string, any>[];
        channel(id: string): Record<string, any> | undefined;
        channels(guildId?: string): Record<string, any>[];
        cachedDmSummaries(): { channel_id: string; id: string; authorId: string; hasQuestion: boolean; isBot: boolean; group: boolean; }[];
        /** Snapshot unread message channels, or recheck an earlier batch before sending it. */
        unreadChannels(batch?: readonly Equicord.ChannelAck[]): Equicord.ChannelAck[];
        /** The open threads or forum posts you follow in this channel. */
        joinedThreads(parentId: string): { id: string; name: string; }[];
        activeChannelId(): string | null;
        /** Whether a Phoenix window is in the foreground. Always true off Windows for now. */
        windowFocused(): boolean;
        relationship(userId: string): Record<string, any> | undefined;
        friends(): Record<string, any>[];
        blocked(): Record<string, any>[];
        voiceState(userId: string): Record<string, any> | undefined;
        voiceChannelUsers(channelId: string): Record<string, any>[];
        presence(userId: string): Record<string, any> | undefined;
        messages(channelId: string, limit?: number): Record<string, any>[];
        message(channelId: string, messageId: string): Record<string, any> | undefined;
        /** Frecency settings proto (type 2), kept current by USER_SETTINGS_PROTO_UPDATE. Undefined until loaded. */
        frecency(): Equicord.FrecencySettings | undefined;
        /** Fetches the frecency settings proto unless it is already loaded. */
        loadFrecency(): Promise<Equicord.FrecencySettings>;
        /** The `/users/{id}/profile` response Phoenix last fetched and cached, for the guild when one is given. */
        profile(userId: string, guildId?: string): Record<string, any> | undefined;
    };
    /** Slash commands. They show in Phoenix's command picker, and a command name is taken by the first plugin to register it. */
    readonly commands: {
        /** Throws when the name is taken. Returns a function that removes it. */
        register(command: Equicord.SlashCommand): () => void;
        unregister(name: string): boolean;
        list(): Equicord.CommandInfo[];
        /** Shows a message only this client sees, from the bot "Equicord" unless message.author says otherwise. */
        sendBotMessage(channelId: string, message: string | Record<string, any>): Record<string, any>;
        findOption<T = any>(args: Equicord.CommandArgument[], name: string): T | undefined;
        findOption<T>(args: Equicord.CommandArgument[], name: string, fallbackValue: T): T;
        /** A snowflake for the current time, never the same twice. */
        generateId(): string;
        /** Fills displayName and displayDescription from name and description, in options and choices too. */
        prepareOption<O extends Equicord.CommandOption | Equicord.Command>(opt: O): O;
        readonly ApplicationCommandType: { readonly CHAT_INPUT: 1; readonly USER: 2; readonly MESSAGE: 3; readonly PRIMARY_ENTRY_POINT: 4; };
        readonly ApplicationCommandInputType: {
            readonly BUILT_IN: 0;
            readonly BUILT_IN_TEXT: 1;
            readonly BUILT_IN_INTEGRATION: 2;
            readonly BOT: 3;
            readonly PLACEHOLDER: 4;
        };
        readonly ApplicationCommandOptionType: {
            readonly SUB_COMMAND: 1;
            readonly SUB_COMMAND_GROUP: 2;
            readonly STRING: 3;
            readonly INTEGER: 4;
            readonly BOOLEAN: 5;
            readonly USER: 6;
            readonly CHANNEL: 7;
            readonly ROLE: 8;
            readonly MENTIONABLE: 9;
            readonly NUMBER: 10;
            readonly ATTACHMENT: 11;
        };
        readonly DraftType: {
            readonly ChannelMessage: 0;
            readonly ThreadSettings: 1;
            readonly FirstThreadMessage: 2;
            readonly ApplicationLauncherCommand: 3;
            readonly Poll: 4;
            readonly SlashCommand: 5;
            readonly ForwardContextMessage: 6;
            readonly InteractionModal: 7;
            readonly ScheduledMessage: 8;
        };
        /** Files picked for ATTACHMENT options, kept per channel under DraftType.SlashCommand until the next command or
         * clearAll. The upload id is the option name. */
        readonly uploads: {
            getUpload(channelId: string, uploadId: string, draftType: number): Equicord.CloudUpload | undefined;
            getUploads(channelId: string, draftType: number): Equicord.CloudUpload[];
            getFirstUpload(channelId: string, draftType: number): Equicord.CloudUpload | null;
            getUploadCount(channelId: string, draftType: number): number;
            clearAll(channelId: string, draftType: number): void;
        };
        readonly OptionalMessageOption: Equicord.CommandOption;
        readonly RequiredMessageOption: Equicord.CommandOption;
    };
    /** Both return a function that removes the handler. Handlers are removed when the plugin stops. */
    readonly gateway: {
        on(event: string, handler: Equicord.Listener): () => void;
        before(event: string, handler: Equicord.Interceptor): () => void;
        /** Intercepts outgoing Discord Gateway frames (IDENTIFY, PRESENCE_UPDATE, VOICE_STATE_UPDATE, etc.). */
        beforeSend(
            opOrName: string | number,
            handler: (data: any, frame: Equicord.OutboundGatewayFrame) => any | false,
        ): () => void;
        /** Observes outgoing Discord Gateway frames after send. */
        onSend(
            opOrName: string | number,
            handler: (data: any, frame: Equicord.OutboundGatewayFrame) => void,
        ): () => void;
        /** Queues an outgoing Discord Gateway frame `{"op": op, "d": d}` to send on the live session. */
        send(op: number, d?: any): void;
        /** Feeds an event to Phoenix as if the gateway sent it: MESSAGE_CREATE, MESSAGE_UPDATE, MESSAGE_DELETE,
         * MESSAGE_DELETE_BULK, MESSAGE_REACTION_ADD, MESSAGE_REACTION_REMOVE, TYPING_START, PRESENCE_UPDATE,
         * CHANNEL_UPDATE or THREAD_UPDATE. A channel or thread update replaces what Phoenix has, so pass the whole
         * payload the gateway sent, not only the changed fields. */
        dispatch(event: string, data: Record<string, any>): void;
    };
    /** Rejects when the status is not 2xx. The error has the response fields on it. */
    readonly RestAPI: {
        readonly get: Equicord.Request;
        readonly post: Equicord.Request;
        readonly put: Equicord.Request;
        readonly patch: Equicord.Request;
        readonly del: Equicord.Request;
        /** Runs before any outgoing Discord REST request. Mutate request.body or return { cancel: true }. */
        onBeforeRequest(handler: (request: Equicord.OutgoingRestRequest) => void | Equicord.Cancel): () => void;
    };
    readonly native: Equicord.Natives;
    readonly composer: {
        getDraft(channelId: string): string;
        /** Drafts that are not empty, timestamp in ms of the last change. */
        getDrafts(): { channelId: string; draft: string; timestamp: number }[];
        /** Insert text at the cursor of the current channel's chat input, through Phoenix's own edit path. */
        insertText(text: string): void;
        /** Replace the whole draft of the current channel's chat input. */
        setDraft(text: string): void;
    };
    readonly messages: {
        /** Runs before a message is sent. Keep it fast, the send waits at most 100 ms. Returns a function that removes it. */
        onBeforeSend(
            handler: (
                channelId: string,
                message: Equicord.OutgoingMessage,
                options: Equicord.SendMessageOptions,
                props: Equicord.SendMessageProps,
            ) => void | Equicord.Cancel | Promise<void | Equicord.Cancel>,
        ): () => void;
        /** Runs before a message edit is saved. Keep it fast, the edit waits at most 100 ms. Returns a function that removes it. */
        onBeforeEdit(
            handler: (channelId: string, messageId: string, message: Equicord.EditedMessage) => void | Equicord.Cancel | Promise<void | Equicord.Cancel>,
        ): () => void;
        /** Runs on a left click on a message row. Returns a function that removes it. */
        onClick(
            handler: (message: Record<string, any>, channel: Record<string, any>, event: Equicord.MessageClickEvent) => void,
        ): () => void;
        /** Delivers an ephemeral local bot/system message in the channel (currently routed via toast). */
        /** Shows a message only this client sees. A title is put in bold above the content. */
        sendBotMessage(channelId: string, message: string | Record<string, any>): Record<string, any>;
        /** Patches a cached message in shared stores and notifies local MESSAGE_UPDATE listeners. */
        updateMessage(channelId: string, messageId: string, patch?: Record<string, any>): boolean;
    };
    /** Users Phoenix has cached, and the signed in user. Undefined for anyone else. */
    readonly users: {
        get(id: string): Equicord.User | undefined;
    };
    readonly images: {
        decode(bytes: Uint8Array): Promise<Equicord.ImageFrame[]>;
        text(width: number, text: string, options?: {
            font?: "sans-serif" | "serif" | "monospace";
            size?: number;
            padding?: number;
            color?: number;
            background?: number;
        }): Promise<Equicord.ImageFrame>;
        canvas(width: number, height: number, layers?: {
            image: Equicord.ImageFrame;
            x: number;
            y: number;
            width: number;
            height: number;
            rotate?: 0 | 90 | 180 | 270;
            flipX?: boolean;
            flipY?: boolean;
        }[]): Promise<Equicord.ImageFrame>;
        encodePng(image: Equicord.ImageFrame): Promise<Uint8Array>;
        encodeGif(frames: Equicord.ImageFrame[]): Promise<Uint8Array>;
    };
    /** Native OS JSON file picker/saver dialogs. */
    readonly files: {
        pickJson(): Promise<string | null>;
        /** accept is a comma list like ".mp3,.wav", anything else allows every file. Null when cancelled, rejects past 32 MiB in total. */
        pickFiles(options?: { accept?: string; multiple?: boolean }): Promise<{ name: string; bytes: Uint8Array }[] | null>;
        saveJson(defaultName: string, content: string): Promise<boolean>;
        /** False when cancelled. */
        saveBytes(defaultName: string, bytes: Uint8Array): Promise<boolean>;
        /** level 0 stores, 1 to 9 deflate, defaults to 6. */
        zipSync(files: Record<string, Uint8Array>, options?: { level?: number }): Uint8Array;
    };
    /** Cached Discord user settings from Gateway READY / USER_SETTINGS_UPDATE + REST PATCH helper. */
    readonly userSettings: {
        get<T = any>(key: string, fallback?: T): T;
        getAll(): Record<string, any>;
        getProto(): string | null;
        update(patch: Record<string, any>): Promise<Equicord.Response>;
        definitions(): { group: string; name: string; }[];
        getSetting<T = any>(group: string, name: string): T;
        updateSetting<T = any>(group: string, name: string, value: T | ((old: T) => T)): Promise<void>;
        onChange(handler: (data: Record<string, any>, event: string) => void): () => void;
    };
    readonly audio: {
        readonly AudioType: typeof Equicord.AudioType;
        /** audio is a Discord sound name such as "message1", an https or localhost URL, or a data URI. */
        createAudioPlayer(audio: string, options?: Equicord.AudioPlayerOptions): Equicord.AudioPlayer;
        playAudio(audio: string, options?: Equicord.AudioPlayerOptions): Equicord.AudioPlayer;
        identifyAudioType(audio: string): Equicord.AudioType;
        /** Runs for the audio of every plugin and for Discord's own sounds. */
        addAudioProcessor(key: string, processor: Equicord.AudioProcessor): void;
        removeAudioProcessor(key: string): void;
        defaultAudioNames(): string[];
        /** Discord's sound pack ids, "classic" first. */
        soundpacks(): string[];
        /** The sounds a pack replaces, by name, such as { message1: "bit_message1" } for "retro". */
        getSoundpackMap(pack: string): Record<string, string>;
        readonly audioProcessorFunctions: Record<string, Equicord.AudioProcessor>;
    };
    /** Strict localhost-only UDP & RFC 6455 WebSocket client for desktop companion apps (XSOverlay, Orbolay, Tidal). */
    readonly localSocket: {
        sendUdp(port: number, payload: string | Record<string, any>): number;
        connectWs(
            url: string,
            callbacks?: {
                onOpen?: () => void;
                onMessage?: (data: string) => void;
                onClose?: (code?: number) => void;
                onError?: (message?: string) => void;
            },
        ): {
            readonly id: number;
            send(payload: string | Record<string, any>): void;
            close(): boolean;
        };
    };
};

declare const console: Pick<typeof equicord.log, "info" | "warn" | "error"> & {
    log(...args: unknown[]): void;
    debug(...args: unknown[]): void;
};
declare function setTimeout(fn: (...args: any[]) => void, delay?: number, ...args: any[]): number;
declare function setInterval(fn: (...args: any[]) => void, delay?: number, ...args: any[]): number;
declare function clearTimeout(id?: number): void;
declare function clearInterval(id?: number): void;

/** Only https:// URLs, sent without Discord's token. Resolves for any status like the web fetch. */
declare function fetch(url: string | URL, init?: Equicord.FetchInit): Promise<Equicord.FetchResponse>;

declare class URL {
    constructor(url: string | URL, base?: string | URL);
    static canParse(url: string | URL, base?: string | URL): boolean;
    static parse(url: string | URL, base?: string | URL): URL | null;
    href: string;
    readonly origin: string;
    protocol: string;
    username: string;
    password: string;
    host: string;
    hostname: string;
    port: string;
    pathname: string;
    search: string;
    hash: string;
    readonly searchParams: URLSearchParams;
    toString(): string;
    toJSON(): string;
}

declare class URLSearchParams {
    constructor(init?: string | URLSearchParams | Record<string, string> | Iterable<readonly [string, string]>);
    readonly size: number;
    append(name: string, value: string): void;
    delete(name: string, value?: string): void;
    get(name: string): string | null;
    getAll(name: string): string[];
    has(name: string, value?: string): boolean;
    set(name: string, value: string): void;
    sort(): void;
    forEach(fn: (value: string, name: string, params: URLSearchParams) => void, self?: unknown): void;
    entries(): IterableIterator<[string, string]>;
    keys(): IterableIterator<string>;
    values(): IterableIterator<string>;
    [Symbol.iterator](): IterableIterator<[string, string]>;
    toString(): string;
}

declare class TextEncoder {
    readonly encoding: "utf-8";
    encode(text?: string): Uint8Array;
}

declare class TextDecoder {
    constructor(label?: string, options?: { fatal?: boolean; ignoreBOM?: boolean; });
    readonly encoding: "utf-8";
    decode(input?: ArrayBuffer | ArrayBufferView): string;
}

declare function atob(data: string): string;
declare function btoa(data: string): string;
