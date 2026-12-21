import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { HudSettings as Preferences } from "./hud-state";
import "./hud-settings.css";

const options = [
  ["alwaysOnTop", "始终置顶"],
  ["snap", "屏幕边缘吸附"],
  ["rememberPosition", "记住上次位置"],
] as const;

export function HudSettings() {
  const [loaded, setLoaded] = useState(false);
  return (
    <details className="hud-settings" onToggle={(e) => { if (e.currentTarget.open) setLoaded(true); }}>
      <summary>悬浮窗</summary>
      {loaded && <HudControls />}
    </details>
  );
}

function HudControls() {
  const [settings, setSettings] = useState<Preferences | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [error, setError] = useState("");
  const [reset, setReset] = useState<"idle" | "busy" | "done">("idle");
  const [draftOpacity, setDraftOpacity] = useState<number | null>(null);
  const pending = useRef<Preferences | null>(null);
  const saving = useRef(false);

  useEffect(() => {
    let disposed = false;
    let updated = false;
    setError("");
    // The native menu can change preferences while this dialog is hidden in the tray.
    const stop = listen<Preferences>("hud-settings-changed", ({ payload }) => {
      if (disposed || saving.current) return;
      updated = true;
      setSettings(payload);
      setDraftOpacity(null);
      setReset("idle");
      setError("");
    }).catch(() => undefined);
    void invoke<Preferences>("get_hud_settings").then((value) => {
      if (!disposed && !updated) setSettings(value);
    }).catch(() => {
      if (!disposed && !updated) setError("无法读取悬浮窗设置。");
    });
    return () => {
      disposed = true;
      void stop.then((unlisten) => unlisten?.());
    };
  }, [attempt]);

  async function change(patch: Partial<Preferences>) {
    if (!settings) return;
    setError("");
    setReset("idle");
    pending.current = { ...settings, ...patch };
    setSettings(pending.current);
    // Serialize writes and coalesce edits made while a save is in flight.
    if (saving.current) return;
    saving.current = true;
    let saved = settings;
    while (pending.current) {
      const next = pending.current;
      pending.current = null;
      try {
        saved = await invoke<Preferences>("set_hud_settings", { settings: next });
      } catch {
        if (!pending.current) setError("悬浮窗设置未能保存，已恢复上次的设置。请重试。");
      }
    }
    saving.current = false;
    setSettings(saved);
  }

  async function resetPosition() {
    setError("");
    setReset("busy");
    try {
      await invoke("reset_hud_position");
      setReset("done");
    } catch {
      setError("未能重置悬浮窗位置，请重试。");
      setReset("idle");
    }
  }

  if (!settings) {
    if (!error) return <div className="pref" role="status">正在读取悬浮窗设置…</div>;
    return (
      <div className="pref">
        <span role="alert">{error}</span>
        <button type="button" className="button" onClick={() => setAttempt(attempt + 1)}>重试</button>
      </div>
    );
  }

  const opacity = draftOpacity ?? settings.opacity;
  function commitOpacity() {
    if (draftOpacity !== null && draftOpacity !== settings?.opacity) void change({ opacity: draftOpacity });
    setDraftOpacity(null);
  }

  return (
    <>
      <label className="pref">
        <span>
          关闭主窗口时显示悬浮窗
          <small>关闭此选项后，点主窗口的 × 只会收起到托盘。最小化仍保留在任务栏。</small>
        </span>
        <input
          type="checkbox"
          aria-label="关闭主窗口时显示悬浮窗"
          checked={settings.enabled}
          onChange={(e) => void change({ enabled: e.target.checked })}
        />
      </label>
      {settings.enabled && (
        <>
          <label className="pref">
            <span>
              悬浮窗样式
              <small>{settings.style === "ball" ? "显示剩余比例较低的额度及其周期。" : "显示账号名称和各周期的剩余额度。"}</small>
            </span>
            <select
              aria-label="悬浮窗样式"
              value={settings.style}
              onChange={(e) => void change({ style: e.target.value as Preferences["style"] })}
            >
              <option value="ball">迷你悬浮球</option>
              <option value="bar">横向悬浮条</option>
            </select>
          </label>
          <label className="pref">
            透明度
            <span className="hud-opacity">
              <input
                type="range"
                aria-label="透明度"
                aria-valuetext={opacity + "%"}
                min={50}
                max={100}
                value={opacity}
                onPointerDown={() => setDraftOpacity(settings.opacity)}
                onChange={(e) => {
                  const value = e.target.valueAsNumber;
                  if (draftOpacity !== null) setDraftOpacity(value);
                  else void change({ opacity: value });
                }}
                onPointerUp={commitOpacity}
                onPointerCancel={commitOpacity}
                onBlur={commitOpacity}
              />
              <span>{opacity}%</span>
            </span>
          </label>
          {options.map(([key, label]) => (
            <label className="pref" key={key}>
              {label}
              <input type="checkbox" checked={settings[key]} onChange={(e) => void change({ [key]: e.target.checked })} />
            </label>
          ))}
          <div className="pref">
            <span role="status">{reset === "done" && "已重置悬浮窗位置。"}</span>
            <button type="button" className="button" onClick={resetPosition} disabled={reset === "busy"}>
              重置悬浮窗位置
            </button>
          </div>
        </>
      )}
      {error && <p role="alert">{error}</p>}
    </>
  );
}
