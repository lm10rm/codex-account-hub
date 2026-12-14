import { invoke } from "@tauri-apps/api/core";
import { useEffect,useRef,useState } from "react";
import type { UsageSnapshot } from "./types";

type Report = {
  version:string; cli:string|null; source:string|null; login:boolean; handshake:boolean;
  desktop:boolean; mode:string; reason:string|null; pending:number; error:string|null; concurrency:number;
};

export function Diagnostics({onClose,live}:{onClose:()=>void;live:UsageSnapshot|null}) {
  const ref=useRef<HTMLDialogElement>(null);
  const [report,setReport]=useState<Report|null>(null);
  const [error,setError]=useState("");
  const [run,setRun]=useState(0);
  useEffect(()=>{
    const dialog=ref.current!;
    dialog.showModal();
    return ()=>dialog.close();
  },[]);
  useEffect(()=>{
    let disposed=false;
    setReport(null); setError("");
    void invoke<Report>("diagnose_environment").then(result=>{ if (!disposed) setReport(result); })
      .catch(()=>{ if (!disposed) setError("无法完成检查，请检查运行环境和账号索引。"); });
    return ()=>{disposed=true;};
  },[run]);
  const verification = !live ? "暂无实时数据" : [
    live.userVerified?"用户已核对":"未返回用户标识",
    live.workspaceVerified?"工作区已核对":"未返回工作区标识",
  ].join(" · ");
  return <dialog ref={ref} className="diagnostics dialog-panel" onCancel={onClose} aria-labelledby="diag-title">
    <h2 id="diag-title">运行诊断</h2>
    <p>使用空临时目录检查 App Server，不登录、不切换账号。身份核验来自最近一次实时查询。</p>
    {!report && !error && <p role="status">正在检查本机环境…</p>}
    {report && <dl>
      <dt>账号管理器</dt><dd>v{report.version}</dd>
      <dt>Codex CLI</dt><dd>{report.cli ? report.source+" · "+report.cli : "未找到兼容版本"}</dd>
      <dt>桌面安装包</dt><dd>{report.desktop?"已发现":"未发现"}</dd>
      <dt>App Server</dt><dd>{report.handshake?"隔离握手通过":"未通过"}</dd>
      <dt>官方登录命令</dt><dd>{report.login?"支持":"未确认"}</dd>
      <dt>认证状态</dt><dd>{report.mode}{report.reason?" · 只读":""}</dd>
      <dt>当前账号核验</dt><dd>{verification}</dd>
      <dt>待核验账号</dt><dd>{report.pending} 个</dd>
      <dt>查询并发上限</dt><dd>{report.concurrency} 个账号</dd>
    </dl>}
    {(error || report?.error || report?.reason) && <p role="alert">{[error,report?.error,report?.reason].filter(Boolean).join(" · ")}</p>}
    <div className="dialog-actions">
      <button className="button secondary" onClick={()=>setRun(r=>r+1)} disabled={!report&&!error}>重新检查</button>
      <button className="button primary" onClick={onClose}>关闭</button>
    </div>
  </dialog>;
}
