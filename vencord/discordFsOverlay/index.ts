/*
 * DiscordFsOverlay: tells discord-fs-overlay who in your voice channel is
 * screen sharing, and who is watching your own stream.
 *
 * It only reads Discord's stream store (no code patches), so Discord updates
 * rarely break it. Data goes to http://127.0.0.1:47822 from Discord's main
 * process, never anywhere else.
 *
 * SPDX-License-Identifier: MIT
 */

import definePlugin, { PluginNative } from "@utils/types";
import { ApplicationStreamingStore, SelectedChannelStore } from "@webpack/common";

const Native = VencordNative.pluginHelpers.DiscordFsOverlay as PluginNative<typeof import("./native")>;

const HEARTBEAT_MS = 5000;

let timer: ReturnType<typeof setInterval> | undefined;
let last = "";

function streamKey(s: { streamType?: string; guildId?: string | null; channelId: string; ownerId: string; }) {
    return s.guildId
        ? `guild:${s.guildId}:${s.channelId}:${s.ownerId}`
        : `call:${s.channelId}:${s.ownerId}`;
}

function collect() {
    const channelId = SelectedChannelStore.getVoiceChannelId();
    let streaming: string[] = [];
    let viewers: string[] = [];
    if (channelId) {
        try {
            streaming = ApplicationStreamingStore.getAllApplicationStreamsForChannel(channelId).map(s => s.ownerId);
        } catch { /* store shape changed: send nothing rather than crash */ }
        try {
            const mine = ApplicationStreamingStore.getCurrentUserActiveStream();
            if (mine) {
                viewers = ApplicationStreamingStore.getViewerIds(mine as any)
                    ?? ApplicationStreamingStore.getRTCStream(streamKey(mine))?.viewerIds
                    ?? [];
            }
        } catch { }
    }
    return JSON.stringify({ streaming: [...new Set(streaming)], viewers: [...new Set(viewers)] });
}

function push(force = false) {
    const body = collect();
    if (!force && body === last) return;
    last = body;
    Native.send(body);
}

const onChange = () => push();

export default definePlugin({
    name: "DiscordFsOverlay",
    description: "Shows screen shares and who is watching your stream in discord-fs-overlay",
    authors: [{ name: "Kenikeee", id: 0n }],

    start() {
        ApplicationStreamingStore.addChangeListener(onChange);
        SelectedChannelStore.addChangeListener(onChange);
        // Heartbeat, so the overlay notices if Discord closes or the plugin stops.
        timer = setInterval(() => push(true), HEARTBEAT_MS);
        push(true);
    },

    stop() {
        ApplicationStreamingStore.removeChangeListener(onChange);
        SelectedChannelStore.removeChangeListener(onChange);
        clearInterval(timer);
        last = "";
        Native.send(JSON.stringify({ streaming: [], viewers: [] }));
    },
});
