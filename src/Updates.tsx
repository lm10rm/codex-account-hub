import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { version } from "../package.json";
import { Icon } from "./Icon";
import { stableRelease } from "./organize";

const endpoint = "https://api.github.com/repos/lm10rm/codex-account-hub/releases/latest";

export function Updates() {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const check = async () => {
    setBusy(true);
    setMessage("");
    try {
      const res = await fetch(endpoint, {
        credentials: "omit",
        referrerPolicy: "no-referrer",
        redirect: "error",
        cache: "no-store",
        signal: AbortSignal.timeout(10000),
      });
      if (!res.ok) throw new Error();
      const latest = stableRelease(await res.json(), version);
      setMessage(
        latest ? "发现新版本 " + latest + "，请前往项目发布页核对校验值并下载。" : "未发现更新的稳定版本。",
      );
    } catch {
      setMessage("无法确认最新版本，请检查网络或前往项目发布页。");
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <div className="pref">
        <span>
          Codex Account Hub · v{version}
          <small>仅在点击时访问 GitHub，不自动下载或安装。</small>
        </span>
        <button className="button" disabled={busy} onClick={check}>
          {busy ? "检查中…" : "检查更新"}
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
    </>
  );
}
