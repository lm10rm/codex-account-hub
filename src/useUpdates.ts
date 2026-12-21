import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { version } from "../package.json";
import {
  AUTO_KEY, STATE_KEY, STARTUP_DELAY, initialAutoCheck, readUpdateMemory,
  checked, checkDue, dismiss, retryLater, shouldRemind,
} from "./update-policy";

export type Offer = { version: string; notes: string };
type Request = { manual: boolean; discarded: boolean };

function canPrompt() {
  return !document.hidden && document.hasFocus() &&
    !document.querySelector('dialog[open], [role="dialog"], input:focus, textarea:focus, select:focus');
}

export function useUpdates(busy: boolean, dashboard: boolean, settings: boolean) {
  const [auto, setAuto] = useState(() => {
    try { return initialAutoCheck(localStorage); }
    catch { return null; }
  });
  const [memory, setMemory] = useState(() => {
    try { return readUpdateMemory(localStorage.getItem(STATE_KEY), version); }
    catch { return readUpdateMemory(null, version); }
  });
  const [storageError, setStorageError] = useState(false);
  const [offer, setOffer] = useState<Offer | null>(null);
  const [open, setOpen] = useState(false);
  const [message, setMessage] = useState("");
  const [checking, setChecking] = useState<"manual" | "auto" | null>(null);
  const request = useRef<Request | null>(null);
  const [startAt] = useState(() => Date.now() + STARTUP_DELAY);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    try {
      if (auto !== null) localStorage.setItem(AUTO_KEY, auto ? "on" : "off");
      // The backend owns the actual install offer. Never persist download URLs or notes.
      localStorage.setItem(STATE_KEY, JSON.stringify(memory));
      setStorageError(false);
    } catch {
      setStorageError(true);
    }
  }, [auto, memory]);

  function choose(enabled: boolean) {
    setAuto(enabled);
    if (!enabled && request.current && !request.current.manual) request.current.discarded = true;
  }

  useEffect(() => {
    if (!settings) {
      setMessage("");
      // Closing settings during a manual request must not pop up over another task.
      if (request.current?.manual) request.current.discarded = true;
    }
  }, [settings]);

  const check = useCallback(async (manual: boolean) => {
    // check_update replaces the backend's pending installer, even on failure.
    // Attach a button click to the same request if the clock got there first.
    if (request.current) {
      if (manual) {
        request.current.manual = true;
        request.current.discarded = false;
        setChecking("manual");
      }
      return;
    }
    const job: Request = { manual, discarded: false };
    request.current = job;
    setChecking(manual ? "manual" : "auto");
    setOffer(null);
    setMessage("");
    try {
      const latest = await invoke<Offer | null>("check_update");
      if (job.discarded && !job.manual) return;
      const now = Date.now();
      setMemory((prev) => checked(prev, latest?.version, now));
      // Preserve the daily cadence even if settings closed while waiting.
      // Keep only the version badge in that case, not an automatic dialog.
      if (job.discarded) return;
      setOffer(latest);
      if (job.manual) {
        if (latest) setOpen(true);
        else setMessage("已是最新稳定版本。");
      }
    } catch (error) {
      if (job.discarded && !job.manual) return;
      const now = Date.now();
      setMemory((prev) => retryLater(prev, now));
      if (job.manual && !job.discarded) setMessage(typeof error === "string" ? error : "无法检查更新，请稍后重试。");
    } finally {
      request.current = null;
      setChecking(null);
    }
  }, []);

  useEffect(() => {
    if (!auto) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const wake = () => { if (!disposed) setTick((value) => value + 1); };
    const delay = window.setTimeout(wake, Math.max(0, startAt - Date.now()));
    // Native ticks continue when WebView timers are throttled in the system tray.
    void listen("background-refresh-clock", wake).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    window.addEventListener("focus", wake);
    document.addEventListener("visibilitychange", wake);
    document.addEventListener("close", wake, true);
    document.addEventListener("focusout", wake);
    return () => {
      disposed = true;
      clearTimeout(delay);
      unlisten?.();
      window.removeEventListener("focus", wake);
      document.removeEventListener("visibilitychange", wake);
      document.removeEventListener("close", wake, true);
      document.removeEventListener("focusout", wake);
    };
  }, [auto, startAt]);

  useEffect(() => {
    const now = Date.now();
    if (!auto || busy || checking || open || now < startAt) return;
    if (checkDue(memory, now)) {
      void check(false);
    } else if (dashboard && offer && shouldRemind(memory, offer.version, now) && canPrompt()) {
      // Give focus changes and dashboard clicks time to settle before showing a modal.
      const timer = window.setTimeout(() => {
        if (!request.current && canPrompt()) setOpen(true);
      }, 600);
      return () => clearTimeout(timer);
    }
  }, [tick, auto, startAt, busy, dashboard, checking, open, memory, offer, check]);

  function close(skip = false) {
    if (offer) {
      const now = Date.now();
      setMemory((prev) => dismiss(prev, offer.version, skip, now));
    }
    setOpen(false);
  }

  return {
    auto, choose, checking, message, setMessage, storageError,
    available: memory.available,
    skipped: !!memory.available && memory.available === memory.skipped,
    badge: !!memory.available && memory.available !== memory.skipped,
    dialog: open ? offer : null,
    close,
    manual: () => check(true),
    // A restored version badge is only a hint. Get a fresh offer after restart.
    details: () => offer ? setOpen(true) : void check(true),
  };
}

export type UpdateControls = ReturnType<typeof useUpdates>;
