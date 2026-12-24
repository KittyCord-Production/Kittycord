import { pickFiles } from "@api/Files";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, MessageStore, PermissionStore, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

async function chooseAttachments(channelId: string, messageId: string, existingAttachmentCount: number) {
    const files = await pickFiles({ accept: "*/*", multiple: true });
    if (files?.length) await addAttachments(channelId, messageId, existingAttachmentCount, files);
}

async function addAttachments(channelId: string, messageId: string, existingAttachmentCount: number, files: { name: string; bytes: Uint8Array; }[]) {
    if (files.length + existingAttachmentCount > 10) {
        const remaining = 10 - existingAttachmentCount;
        if (remaining <= 0) {
            showToast?.("You cannot add more attachments to this message.", "critical");
            return;
        }

        showToast?.(`You can only add ${remaining} more ${remaining === 1 ? "attachment" : "attachments"} to this message.`, "critical");
        return;
    }

    showToast?.("Uploading, this can take a while...");

    const { body: { attachments } } = await RestAPI.post({
        url: `/channels/${channelId}/attachments`,
        body: {
            files: files.map((file, i) => ({
                filename: file.name,
                file_size: file.bytes.length,
                id: String(i),
                is_clip: false
            }))
        }
    }) as { body: { attachments: { id: string, upload_url: string, upload_filename: string; }[]; }; };

    const newAttachments = await Promise.all(
        attachments.map((file, i) =>
            fetch(file.upload_url, {
                method: "PUT",
                body: files[i].bytes
            }).then(() => ({
                id: file.id,
                uploaded_filename: file.upload_filename,
                filename: files[i].name
            }))
        )
    );

    const msg = MessageStore.getMessage(channelId, messageId);

    await RestAPI.patch({
        url: `/channels/${channelId}/messages/${messageId}`,
        body: {
            attachments: [
                ...msg?.attachments ?? [],
                ...newAttachments
            ]
        }
    });

    showToast?.(`${files.length === 1 ? "Attachment" : "Attachments"} added successfully!`, "success");
}

function canAddAttachments(msg: Record<string, any>) {
    return (
        [0, 19].includes(msg.type) &&
        !(Number(msg.flags) & (1 << 13)) &&
        UserStore.getCurrentUser()?.id === msg.author?.id &&
        (msg.attachments?.length ?? 0) < 10
    );
}

definePlugin({
    name: "AddAttachments",
    description: "Allows you to add new attachments while editing messages",
    authors: [Devs.Lumap],
    isVencord: true,

    messagePopoverButton: {
        icon: "icons/Upload.svg",
        render(msg) {
            if (!canAddAttachments(msg)) return null;

            const channel = ChannelStore.getChannel(msg.channel_id);
            if (channel?.type !== 1 && channel?.type !== 3 && !PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel)) return null;

            return {
                label: "Add Attachments",
                icon: "icons/Upload.svg",
                onClick: () => void chooseAttachments(msg.channel_id, msg.id, msg.attachments?.length ?? 0)
            };
        },
    },
});
