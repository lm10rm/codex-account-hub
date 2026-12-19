import { useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { version } from "../package.json";
import { Icon } from "./Icon";

type Offer = { version: string; notes: string };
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

function UpdateDialog({
  offer,
  close,
  setUpdating,
}: {
  offer: Offer;
  close: () => void;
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
        <h2 id="update-title">发现新版本 v{offer.version}</h2>
      </header>
      {offer.notes && <div className="update-notes">{offer.notes}</div>}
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
            <button className="button ghost" onClick={close}>
              稍后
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

export function Updates({ setUpdating }: { setUpdating: (busy: boolean) => void }) {
  const [checking, setChecking] = useState(false);
  const [message, setMessage] = useState("");
  const [offer, setOffer] = useState<Offer | null>(null);
  const check = async () => {
    setChecking(true);
    setMessage("");
    try {
      const latest = await invoke<Offer | null>("check_update");
      if (latest) setOffer(latest);
      else setMessage("已是最新稳定版本。");
    } catch (error) {
      setMessage(typeof error === "string" ? error : "无法检查更新，请稍后重试。");
    } finally {
      setChecking(false);
    }
  };
  return (
    <>
      <div className="pref">
        <span>
          Codex Account Hub · v{version}
          <small>手动检查稳定版，确认后才会下载并安装。</small>
        </span>
        <button className="button" disabled={checking} onClick={check}>
          {checking ? "检查中…" : "检查更新"}
        </button>
      </div>
      {message && <p role="status">{message}</p>}
      <button
        className="text-action scheduler"
        onClick={() =>
          void invoke("open_release_page").catch(() => setMessage("无法打开浏览器，请从项目 README 进入发布页。"))
        }
      >
        前往 GitHub 发布页 <Icon name="arrow" size={14} />
      </button>
      {offer && <UpdateDialog offer={offer} close={() => setOffer(null)} setUpdating={setUpdating} />}
    </>
  );
}
