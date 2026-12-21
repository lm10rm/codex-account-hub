import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { hudSummary, type HudSettings } from "./hud-state";

// The dashboard remains the only owner of account queries and notifications,
// including while it is hidden in the tray.
export function useHudBridge(input: Parameters<typeof hudSummary>[0], refreshCurrent: () => void) {
  const [enabled, setEnabled] = useState(false);
  const sent = useRef<string | null>(null);

  useEffect(() => {
    let disposed = false;
    let changed = false;
    const listeners = [
      listen<HudSettings>("hud-settings-changed", ({ payload }) => {
        changed = true;
        if (!disposed) setEnabled(payload.enabled);
      }),
      listen("hud-refresh-requested", () => {
        if (!disposed) refreshCurrent();
      }),
    ];
    // Listen first so a slow initial read cannot override a user change.
    void listeners[0].then(() => invoke<HudSettings>("get_hud_settings")).then(settings => {
      if (!disposed && !changed) setEnabled(settings.enabled);
    }).catch(() => undefined);
    return () => {
      disposed = true;
      for (const listener of listeners) void listener.then(stop => stop()).catch(() => undefined);
    };
  }, [refreshCurrent]);

  useEffect(() => {
    if (!enabled) {
      sent.current = null;
      return;
    }
    const summary = hudSummary(input);
    const key = JSON.stringify(summary);
    if (sent.current === key) return;
    sent.current = key;
    void invoke("publish_hud", { summary }).catch(() => {
      if (sent.current === key) sent.current = null;
    });
  }, [enabled, input]);
}
