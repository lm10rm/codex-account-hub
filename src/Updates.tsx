import { useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { version } from "../package.json";
import { Icon } from "./Icon";
import { UpdateNotes } from "./UpdateNotes";
import type { Offer, UpdateControls } from "./useUpdates";

type Progress =
  | { phase: "downloading"; received: number; total: number | null }
  | { phase: "connecting" | "verifying" | "waiting" | "installing" };

function DownloadStatus({ status }: { status: Progress }) {
  if (status.phase !== "downloading") {
    const labels = {
      connecting: "正在连接 GitHub…",
      verifying: "正在验证更新包签名…",
      waiting: "正在等待其他操作完成并保存本地数据…",
      installing: "正在安装，管理器即将重启…",
    };
    return <p role="status">{labels[status.phase]}</p>;
  }
  const { received, total } = status;
  const percent = total ? Math.min(100, Math.floor((received / total) * 100)) : undefined;
  const mb = (bytes: number) => (bytes / 1024 / 1024).toFixed(1);
  return (
    <div className="update-progress" role="status">
      <span>正在下载{percent !== undefined && " " + percent + "%"}</span>
      <span>
        {mb(received)}
        {total ? " / " + mb(total) : ""} MB
      </span>
      <progress aria-label="下载进度" max={100} value={percent} />
    </div>
  );
}

export function UpdateDialog({
  offer,
  reminders,
  close,
  setUpdating,
}: {
  offer: Offer;
  reminders: boolean;
  close: (skip?: boolean) => void;
  setUpdating: (busy: boolean) => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [status, setStatus] = useState<Progress | null>(null);
  const [failure, setFailure] = useState("");
  const [cancelling, setCancelling] = useState(false);
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);

  async function install() {
    setUpdating(true);
    setFailure("");
    setStatus({ phase: "connecting" });
    const progress = new Channel<Progress>();
    progress.onmessage = setStatus;
    try {
      await invoke("install_update", { version: offer.version, progress });
      // The Windows updater exits the process on successful handoff.
    } catch (error) {
      progress.onmessage = () => {};
      setFailure(typeof error === "string" ? error : "更新失败，请重试或前往发布页。");
      setStatus(null);
      setCancelling(false);
      setUpdating(false);
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      await invoke("cancel_update");
    } catch {
      setCancelling(false);
    }
  }

  return (
    <dialog
      className="dialog-panel hub-panel update-dialog"
      ref={ref}
      aria-labelledby="update-title"
      onCancel={(event) => {
        event.preventDefault();
        event.stopPropagation();
        if (!status) close();
      }}
    >
      <header>
        <div className="update-title">
          <span><Icon name="arrow" size={20} /></span>
          <div>
            <h2 id="update-title">发现新版本 v{offer.version}</h2>
            <small>Codex Account Hub · 当前版本 v{version}</small>
          </div>
        </div>
        {!status && (
          <button className="icon-button" aria-label="关闭" onClick={() => close()}>
            <Icon name="close" />
          </button>
        )}
      </header>
      {offer.notes && <UpdateNotes notes={offer.notes} />}
      {status ? (
        <DownloadStatus status={status} />
      ) : (
        <p>将从 GitHub 下载并验证安装包。安装完成后管理器会自动重启，账号和设置将保留。</p>
      )}
      {failure && (
        <p className="update-error" role="alert">
          {failure}
        </p>
      )}
      <div className="dialog-actions">
        {!status && (
          <>
            {reminders && (
              <button className="text-action skip-update" onClick={() => close(true)}>
                跳过此版本
              </button>
            )}
            <button className="button ghost" onClick={() => close()}>
              {reminders ? "稍后提醒" : "暂不更新"}
            </button>
            <button className="button primary" onClick={install}>
              {failure ? "重试更新" : "立即更新"}
            </button>
          </>
        )}
        {status?.phase === "downloading" && (
          <button className="button" onClick={cancel} disabled={cancelling}>
            {cancelling ? "正在取消…" : "取消下载"}
          </button>
        )}
      </div>
    </dialog>
  );
}

export function Updates({ updates }: { updates: UpdateControls }) {
  const { auto, choose, message, setMessage, available, storageError } = updates;
  const checking = updates.checking === "manual";
  return (
    <>
      <label className="pref">
        <span>
          自动检查更新
          <small>每天向 GitHub 检查一次新版本。仅在你确认后下载。</small>
        </span>
        <input type="checkbox" aria-label="自动检查更新" checked={auto === true}
          onChange={(event) => choose(event.target.checked)} />
      </label>
      <div className="pref">
        <span>
          Codex Account Hub · v{version}
          {available && <small className="update-available">新版本 v{available} {updates.skipped ? "已跳过" : "可用"}</small>}
        </span>
        <div className="choices">
          {available && (
            <button className="button secondary" disabled={checking} onClick={updates.details}>查看详情</button>
          )}
          <button className="button" disabled={checking} onClick={updates.manual}>
            {checking ? "检查中…" : "检查更新"}
          </button>
        </div>
      </div>
      {storageError && <p role="alert">更新偏好未能保存，重启后请重新确认。</p>}
      {message && <p role="status">{message}</p>}
      <button
        className="text-action scheduler"
        onClick={() =>
          void invoke("open_release_page").catch(() => setMessage("无法打开浏览器，请从项目 README 进入发布页。"))
        }
      >
        前往 GitHub 发布页 <Icon name="arrow" size={14} />
      </button>
    </>
  );
}
