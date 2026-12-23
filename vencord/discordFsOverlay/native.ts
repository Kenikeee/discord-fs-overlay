/*
 * Runs in Discord's main process, so the request is not subject to the web
 * page's content security policy.
 *
 * SPDX-License-Identifier: MIT
 */

import { IpcMainInvokeEvent } from "electron";

export async function send(_: IpcMainInvokeEvent, body: string) {
    try {
        await fetch("http://127.0.0.1:47822/", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body,
            signal: AbortSignal.timeout(1000),
        });
    } catch {
        // Overlay not running: nothing to do.
    }
}
