import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Icon } from "./Icon";
import type { UsageSnapshot } from "./types";
import "./add-account.css";

type Source = "picker" | "paste" | "drop";
type Status = "ready" | "duplicate" | "current" | "conflict" | "invalid" | "failed" | "imported";
type Row = { source: string; email: string | null; status: Status; message: string; retryable?: boolean };
type Preview = { revision: number; rows: Row[] };
type Outcome = Pick<Row, "status" | "message" | "retryable"> & { usage: UsageSnapshot | null; needsRecovery: boolean };
type Props = {
  canLogin: boolean;
  current: "saved" | "missing" | "available";
  onClose: () => void;
  onLogin: () => void;
  onCurrent: () => void;
  onImported: (usage: UsageSnapshot[], needsRecovery: boolean) => Promise<void>;
};

export function AddAccount({ canLogin, current, onClose, onLogin, onCurrent, onImported }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [json, setJson] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return (
    <dialog
      className="dialog-panel hub-panel account-adder"
      ref={dialog}
      aria-labelledby="add-title"
      onCancel={(e) => { e.preventDefault(); if (!busy) onClose(); }}
    >
      <header>
        <h2 id="add-title">{json ? "导入 JSON" : "添加账号"}</h2>
        <button className="icon-button" aria-label="关闭" onClick={onClose} disabled={busy}><Icon name="close" /></button>
      </header>
      {json ? (
        <JsonImport key={attempt} onReselect={() => setAttempt(attempt + 1)}
          onBack={() => setJson(false)} onClose={onClose} onImported={onImported} busy={busy} setBusy={setBusy} />
      ) : (
        <div className="add-methods">
          <button disabled={!canLogin} onClick={onLogin}>
            <Icon name="arrow" size={21} />
            <span>官方网页登录<small>{canLogin ? "打开浏览器或复制登录链接，获取新的授权" : "当前 Codex 版本不支持网页登录"}</small></span>
          </button>
          <button onClick={() => setJson(true)}>
            <Icon name="folder" size={21} />
            <span>导入 JSON<small>选择或拖入备份文件，也可粘贴文件或 JSON 文本</small></span>
          </button>
          <button disabled={current !== "available"} onClick={onCurrent}>
            <Icon name="terminal" size={21} />
            <span>导入当前账号<small>{current === "saved" ? "当前账号已保存" : current === "missing" ? "Codex 当前没有可导入的登录" : "保存 Codex 当前登录的授权"}</small></span>
          </button>
        </div>
      )}
    </dialog>
  );
}

type JsonProps = Pick<Props, "onImported" | "onClose"> & {
  busy: boolean;
  setBusy: (value: boolean) => void;
  onBack: () => void;
  onReselect: () => void;
};

function JsonImport({ onImported, onClose, onBack, onReselect, busy, setBusy }: JsonProps) {
  const request = useRef("");
  const locked = useRef(false);
  const stop = useRef(false);
  const [stopping, setStopping] = useState(false);
  const [ready, setReady] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [preview, setPreview] = useState<Preview>();
  const [selected, setSelected] = useState<number[]>([]);
  const [aliases, setAliases] = useState<Record<number, string>>({});
  const [error, setError] = useState("");
  const [progress, setProgress] = useState("");
  const [finished, setFinished] = useState(false);
  const [interrupted, setInterrupted] = useState(false);
  const [recovery, setRecovery] = useState(false);
  const [working, setWorking] = useState<number>();
  const picking = !preview && !finished && !busy && ready;

  const review = useCallback(async (source: Source) => {
    if (!picking || locked.current) return;
    locked.current = true;
    setBusy(true);
    setError("");
    setDragging(false);
    try {
      const next = await invoke<Preview | null>("preview_json_import", { requestId: request.current, source });
      if (!next) return;
      setPreview(next);
      setSelected(next.rows.flatMap((row, i) => row.status === "ready" ? [i] : []));
    } catch (reason) {
      setError(String(reason));
    } finally {
      locked.current = false;
      setBusy(false);
    }
  }, [picking, setBusy]);

  useEffect(() => {
    const id = crypto.randomUUID();
    request.current = id;
    let disposed = false;
    void invoke("begin_json_import", { requestId: id })
      .then(() => { if (!disposed) setReady(true); })
      .catch(() => { if (!disposed) setError("导入窗口初始化失败，请返回后重试"); });
    return () => {
      disposed = true;
      void invoke("close_json_import", { requestId: id }).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!picking) return;
    let disposed = false;
    // Leave the clipboard in Windows. No renderer access to files or JSON text.
    const key = (event: KeyboardEvent) => {
      if (!event.isTrusted || !event.ctrlKey || event.altKey || event.shiftKey || event.code !== "KeyV") return;
      event.preventDefault();
      if (!event.repeat) void review("paste");
    };
    window.addEventListener("keydown", key);
    const stops = [
      listen<string>("json-import-drop", ({ payload }) => {
        if (!disposed && payload === request.current) void review("drop");
      }, { target: "main" }),
      listen("tauri://drag-enter", () => { if (!disposed) setDragging(true); }, { target: "main" }),
      listen("tauri://drag-leave", () => { if (!disposed) setDragging(false); }, { target: "main" }),
    ];
    return () => {
      disposed = true;
      window.removeEventListener("keydown", key);
      for (const stop of stops) void stop.then((off) => off()).catch(() => {});
    };
  }, [picking, review]);

  const rows = preview?.rows ?? [];
  const retry = rows.flatMap((r, index) => r.retryable ? [index] : []);
  const indicesRemaining = working === undefined ? 0 : (finished ? retry : selected).filter((i) => i > working).length;
  const successes = rows.filter((r) => r.status === "imported").length;
  const failures = rows.filter((r) => r.status === "failed" || r.status === "invalid").length;

  async function confirm(indices: number[]) {
    if (locked.current || !preview || !indices.length || recovery) return;
    locked.current = true;
    setBusy(true);
    setError("");
    stop.current = false;
    setStopping(false);
    const usage: UsageSnapshot[] = [];
    let needsRecovery = false;
    const updated = [...rows];
    try {
      for (const [position, index] of indices.entries()) {
        if (stop.current) break;
        setWorking(index);
        setProgress(`正在验证 ${position + 1} / ${indices.length}`);
        const result = await invoke<Outcome>("confirm_json_import", {
          requestId: request.current, revision: preview.revision, index,
          label: aliases[index]?.trim() || null,
        });
        updated[index] = { ...updated[index], status: result.status, retryable: result.retryable, message: result.message };
        setPreview({ ...preview, rows: [...updated] });
        if (result.usage) usage.push(result.usage);
        if (result.needsRecovery) {
          needsRecovery = true;
          setRecovery(true);
          break;
        }
      }
    } catch (reason) {
      // A rejected command has no row outcome. Keep completed rows and
      // discard the old request/revision when the user selects again.
      setInterrupted(true);
      setError(String(reason));
    } finally {
      setWorking(undefined);
      setStopping(false);
      setProgress("");
      setFinished(true);
      try {
        if (usage.length || needsRecovery) await onImported(usage, needsRecovery);
      } catch {
        setError("账号列表未能更新，请关闭后刷新。");
      }
      locked.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="json-import" aria-busy={busy}>
      {!finished && !preview && (
        <button className={`import-drop${dragging ? " dragging" : ""}`} disabled={!picking} onClick={() => void review("picker")}>
          <Icon name="folder" size={30} />
          <strong>选择或拖入 JSON 文件</strong>
          <span>也可按 <kbd>Ctrl + V</kbd> 粘贴文件或完整 JSON 文本</span>
          <small>每次最多 20 个文件，单份不超过 1 MB</small>
        </button>
      )}
      {!finished && (
        <p>请仅导入自己的 Codex 单账号备份。预览只在本机进行，确认后由 Codex 在线验证。不会切换当前登录、修改源文件或覆盖已保存账号。{!preview && "复制的文本可能保留在剪贴板历史中。"}</p>
      )}
      {preview && (
        <>
          <div className="import-summary" role="status">
            {progress || (interrupted
              ? successes ? `导入中断 · 已导入 ${successes}` : "导入中断 · 尚未导入"
              : finished
              ? `已导入 ${successes} · 跳过 ${rows.length - successes - failures} · 失败 ${failures}`
              : `共 ${rows.length} 份 · 已选 ${selected.length} 份`)}
            {working !== undefined && indicesRemaining > 0 && (
              <button className="text-action" disabled={stopping} onClick={() => { stop.current = true; setStopping(true); }}>
                {stopping ? "当前项完成后停止" : "停止后续导入"}
              </button>
            )}
            {(!finished || interrupted) && !busy && <button className="text-action" onClick={onReselect}>重新选择</button>}
          </div>
          <ul className="import-rows" aria-label="导入明细">
            {rows.map((row, index) => (
              <li key={index} className={`import-${row.status}`}>
                {row.status === "ready" && !finished ? (
                  <input type="checkbox" aria-label={`导入第 ${index + 1} 份`} checked={selected.includes(index)}
                    disabled={busy} onChange={(e) => setSelected(e.target.checked ? [...selected, index].sort((a,b) => a-b) : selected.filter((i) => i !== index))} />
                ) : <Icon name={row.status === "imported" ? "check" : "list"} />}
                <span>
                  <strong>{row.email ?? row.source}</strong>{row.email && <small>{row.source}</small>}
                  {row.status === "ready" && !finished && (
                    <input className="import-alias" aria-label={`第 ${index + 1} 份别名`}
                      placeholder="别名（可选）" maxLength={80} disabled={busy || !selected.includes(index)}
                      value={aliases[index] ?? ""}
                      onChange={(e) => setAliases({ ...aliases, [index]: e.target.value })} />
                  )}
                </span>
                <span>{working === index ? "正在验证…" : finished && row.status === "ready"
                  ? interrupted && selected.includes(index) ? "未完成" : "已跳过"
                  : row.message}</span>
              </li>
            ))}
          </ul>
        </>
      )}
      {recovery && <p role="alert">已停止后续导入，请返回看板检查并恢复临时文件。</p>}
      {error && <p role="alert">{error}</p>}
      <div className="import-actions">
        {finished ? (
          <>
            {retry.length > 0 && !recovery && !interrupted && <button className="button" disabled={busy} onClick={() => void confirm(retry)}>重试失败项</button>}
            <button className="button primary" disabled={busy} onClick={onClose}>完成</button>
          </>
        ) : (
          <>
            <button className="button" disabled={busy} onClick={onBack}>返回</button>
            <button className="button" disabled={busy} onClick={onClose}>取消</button>
            {!preview && <button className="button" disabled={!picking} onClick={() => void review("paste")}>粘贴</button>}
            <button className="button primary" disabled={!selected.length || busy} onClick={() => void confirm(selected)}>确认导入</button>
          </>
        )}
      </div>
    </div>
  );
}
