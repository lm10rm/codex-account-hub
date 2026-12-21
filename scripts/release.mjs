// Release the committed main revision through the existing Windows tag workflow.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const repo = "lm10rm/codex-account-hub";
const usage = `npm run release [-- --check | --draft | --yes | --help]
npm run release -- --resume vX.Y.Z [--draft | --yes]
默认在正式发布前询问。--check 仅检查本地，--draft 核验后保留草稿，--yes 自动正式发布。
--resume 从已有远端标签继续，不推送代码或标签，无需切换分支或清理工作区。`;
const stableTag = /^v(0|[1-9]\d*)(\.(0|[1-9]\d*)){2}$/;
const text = (path) => readFileSync(path, "utf8").trim();
const normalize = (value) => value.replace(/\r\n/g, "\n").trim();

function parseArgs(args) {
  if (args[0] === "--resume") {
    const [, resumeTag, mode = ""] = args;
    if (args.length > 3 || !stableTag.test(resumeTag) || !["", "--draft", "--yes"].includes(mode)) throw new Error(usage);
    return { resumeTag, mode };
  }
  const [mode = ""] = args;
  if (args.length > 1 || !["", "--check", "--draft", "--yes", "--help"].includes(mode)) throw new Error(usage);
  return { mode };
}

function execute(file, args) {
  return execFileSync(file, args, {
    cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"],
    env: { ...process.env, GH_PROMPT_DISABLED: "1", GH_HOST: "github.com", GIT_TERMINAL_PROMPT: "0" },
  }).trim();
}

function cli(...args) {
  if (args[0] !== "repo") args.push("--repo", repo);
  try {
    return execute("gh", args);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
    const portable = join(root, "src-tauri/target/tooling/gh_2.108.0_windows_amd64/bin/gh.exe");
    if (!existsSync(portable)) throw new Error("请先安装 GitHub CLI 并用 gh auth login 登录。");
    return execute(portable, args);
  }
}

async function confirm() {
  if (!process.stdin.isTTY) return false;
  const terminal = createInterface({ input: process.stdin, output: process.stdout });
  try {
    return /^y(es)?$/i.test((await terminal.question("正式发布并设为最新版本？[y/N] ")).trim());
  } finally {
    terminal.close();
  }
}

function verifyOrigin(git) {
  for (const flags of [[], ["--push"]]) {
    const url = git("remote", "get-url", ...flags, "--all", "origin");
    if (!["https://github.com/", "git@github.com:", "ssh://git@github.com/"]
      .some((prefix) => url.replace(/\.git$/, "") === prefix + repo)) {
      throw new Error("origin 必须指向唯一的 GitHub 仓库 " + repo);
    }
  }
}

// Both new and resumed releases read metadata from one immutable commit.
function readPlan(git, sha, expectedTag) {
  const read = (name) => git("cat-file", "blob", sha + ":" + name);
  const version = JSON.parse(read("package.json")).version;
  const tag = "v" + version;
  if (expectedTag && tag !== expectedTag) throw new Error("远端标签 " + expectedTag + " 与提交中的版本号不符。");
  const lock = JSON.parse(read("package-lock.json"));
  const versions = [
    lock.version, lock.packages[""].version, JSON.parse(read("src-tauri/tauri.conf.json")).version,
    read("src-tauri/Cargo.toml").match(/^version = "([^"]+)"/m)?.[1],
    read("src-tauri/Cargo.lock").match(/^name = "codex-account-hub"\s+version = "([^"]+)"/m)?.[1],
  ];
  if (typeof version !== "string" || !stableTag.test(tag) || versions.some((v) => v !== version)) {
    throw new Error("请核对 package、Cargo、Tauri 及锁文件的版本号。");
  }
  const notePath = "docs/releases/" + tag + ".md";
  if (!git("ls-tree", "--name-only", sha, "--", notePath)) throw new Error("请填写并提交 " + notePath);
  const notes = normalize(read(notePath));
  if (!notes) throw new Error("更新说明为空：" + notePath);
  return { version, tag, sha, notes };
}

function localTag(git, tag, sha) {
  const tagObject = git("tag", "--list", "--format=%(objectname)", tag);
  if (tagObject && tagObject !== sha && git("rev-parse", tagObject + "^{}") !== sha) {
    throw new Error("本地标签 " + tag + " 指向其他提交，已停止。");
  }
  return tagObject;
}

function localPlan(git) {
  const hint = "如需续发已推送的版本，请用 npm.cmd run release -- --resume vX.Y.Z。";
  if (git("branch", "--show-current") !== "main") throw new Error("请在 main 分支发版。" + hint);
  const sha = git("rev-parse", "HEAD");
  if (git("status", "--porcelain", "--untracked-files=normal")) {
    throw new Error("工作区有未提交的修改，请先检查并提交。" + hint);
  }
  const plan = readPlan(git, sha);
  return { ...plan, tagObject: localTag(git, plan.tag, sha) };
}

function remoteCommit(git, tag) {
  const ref = "refs/tags/" + tag;
  const rows = git("ls-remote", "origin", ref, ref + "^{}");
  if (!rows) return null;
  const refs = new Map(rows.split(/\r?\n/).map((line) => line.split(/\s+/).reverse()));
  const sha = refs.get(ref + "^{}") ?? refs.get(ref);
  if (!/^[a-f0-9]{40}$/.test(sha)) throw new Error("无法核对远端标签 " + tag);
  return sha;
}

function resumePlan(git, tag) {
  const sha = remoteCommit(git, tag);
  if (!sha) throw new Error("远端标签 " + tag + " 不存在，无法续发。");
  if (!localTag(git, tag, sha)) {
    // Fetch the objects only, without updating local branches, tags or FETCH_HEAD.
    git("fetch", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--refmap=", "origin", "refs/tags/" + tag);
  }
  return readPlan(git, sha, tag);
}

function checkReleases(gh, tag) {
  const releases = JSON.parse(gh("release", "list", "--limit", "100", "--json", "tagName,isDraft,isPrerelease"));
  for (const release of releases) {
    if (release.tagName === tag && !release.isDraft) throw new Error(tag + " 已发布，请勿重复发布。");
    if (!release.isDraft && !release.isPrerelease && /^v\d+\.\d+\.\d+$/.test(release.tagName)
        && release.tagName.localeCompare(tag, "en", { numeric: true }) > 0) {
      throw new Error("已有更新的正式版 " + release.tagName + "，已停止。");
    }
  }
  return releases.some((release) => release.tagName === tag);
}

function findBuild(gh, { tag, sha }) {
  // Match a tag push, never a PR or a manual build for the same commit.
  const runs = JSON.parse(gh("run", "list", "--workflow", "windows.yml", "--event", "push",
    "--commit", sha, "--json", "databaseId,attempt,headBranch,headSha,status,conclusion,url"));
  return runs.find((item) => item.headBranch === tag && item.headSha === sha);
}

async function waitForBuild(gh, plan, wait, log) {
  let runId;
  let lastStatus;
  for (let tick = 0; tick < 420; tick++) {
    const run = findBuild(gh, plan);
    if (!run && tick >= 12) throw new Error("尚未找到标签构建，请检查 Actions 后重新运行。");
    if (run) {
      runId ??= run.databaseId;
      if (run.databaseId !== runId) throw new Error("构建编号变化，请重新核对。");
      if (run.status !== lastStatus) log(run.status + "  " + run.url);
      lastStatus = run.status;
      if (run.status === "completed") {
        if (run.conclusion !== "success") {
          throw new Error("构建未通过：" + run.conclusion + "。请检查 " + run.url + "，修复或重跑后再继续。");
        }
        return run;
      }
    }
    await wait(10_000);
  }
  throw new Error("等待构建超时，可稍后重新运行以继续。");
}

function draftSnapshot(gh, tag) {
  const draft = JSON.parse(gh("release", "view", tag, "--json", "databaseId,tagName,isDraft,isPrerelease,assets,body"));
  if (!draft.isDraft || draft.isPrerelease || draft.tagName !== tag || !draft.databaseId) {
    throw new Error("找不到对应的正式版草稿，已停止。");
  }
  // Ignore download counters, but invalidate approval if any asset is replaced.
  const assets = draft.assets.map(({ id, name, size, updatedAt, digest }) => {
    if (!id || !size) throw new Error("草稿附件不完整。");
    return { id, name, size, updatedAt, digest };
  }).sort((a, b) => a.name.localeCompare(b.name));
  return { id: draft.databaseId, body: draft.body, assets };
}

function verifyDraft(gh, plan, run, draft) {
  const { version, tag, notes } = plan;
  const exe = "Codex-Account-Hub_" + version + "_x64-setup.exe";
  const names = [exe, exe + ".sha256", exe + ".sig", "latest.json"].sort();
  const matches = (files) => files.length === names.length && files.sort().every((name, i) => name === names[i]);
  if (!matches(draft.assets.map((a) => a.name))) throw new Error("草稿附件必须包含安装包、SHA-256、签名和 latest.json。");

  const temp = mkdtempSync(join(tmpdir(), "hub-release-"));
  try {
    const build = join(temp, "build");
    const files = join(temp, "draft");
    // Use the exact CI artifact that passed the updater's signature and tamper tests.
    gh("run", "download", String(run.databaseId), "--name", "windows-x64", "--dir", build);
    gh("release", "download", tag, "--dir", files);
    if (!matches(readdirSync(build)) || !matches(readdirSync(files))) throw new Error("下载的附件列表不符。");
    for (const name of names) {
      if (!readFileSync(join(build, name)).equals(readFileSync(join(files, name)))) {
        throw new Error("草稿与已验签的 CI 产物不一致：" + name);
      }
    }
    const hash = createHash("sha256").update(readFileSync(join(files, exe))).digest("hex");
    if (text(join(files, exe + ".sha256")) !== hash + "  " + exe) throw new Error("安装包 SHA-256 不符。");
    const manifest = JSON.parse(text(join(files, "latest.json")));
    const platform = manifest.platforms?.["windows-x86_64"];
    const url = "https://github.com/" + repo + "/releases/download/" + tag + "/" + exe;
    if (manifest.version !== version || normalize(manifest.notes ?? "") !== notes ||
        platform?.url !== url || !platform.signature || platform.signature !== text(join(files, exe + ".sig"))) {
      throw new Error("更新清单的版本、说明、下载地址或签名不符。");
    }
    return hash;
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
}

function startBuild(git, plan, hasDraft, log) {
  const { tag, sha, tagObject } = plan;
  const remote = remoteCommit(git, tag);
  if (remote) {
    if (remote !== sha) throw new Error("远端标签 " + tag + " 指向其他提交，禁止覆盖。");
    return log("远端标签与当前提交一致，继续检查构建和草稿。");
  }
  if (hasDraft) throw new Error("已有同名草稿但远端缺少标签，请先核对。");
  if (!tagObject) git("tag", tag, sha);
  const target = tagObject || localTag(git, tag, sha);
  if (!target) throw new Error("无法核对本地标签 " + tag);
  log("推送 main 和 " + tag);
  git("push", "--atomic", "--no-follow-tags", "origin", sha + ":refs/heads/main", target + ":refs/tags/" + tag);
}

export async function release(args, {
  git = (...args) => execute("git", args), gh = cli,
  ask = confirm, wait = sleep, log = console.log,
} = {}) {
  const { mode, resumeTag } = parseArgs(args);
  if (mode === "--help") return log(usage);

  verifyOrigin(git);
  const local = resumeTag ? null : localPlan(git);
  const tag = resumeTag ?? local.tag;
  if (local) log(repo + "  " + tag + "  " + local.sha + "\n" + local.notes);
  if (mode === "--check") return log("本地检查通过。未连接远端或创建标签。");

  const permission = gh("repo", "view", repo, "--json", "viewerPermission", "--jq", ".viewerPermission");
  if (!["ADMIN", "MAINTAIN", "WRITE"].includes(permission)) throw new Error("请用有仓库写入权限的 GitHub 账号登录。");
  const hasDraft = checkReleases(gh, tag);
  const plan = local ?? resumePlan(git, tag);
  if (resumeTag) log("继续发布 " + repo + "  " + tag + "  " + plan.sha + "\n" + plan.notes);
  else startBuild(git, plan, hasDraft, log);

  const resumeCommand = "npm.cmd run release -- --resume " + tag;
  log("中断后可运行 " + resumeCommand);
  const run = await waitForBuild(gh, plan, wait, log);
  const draft = draftSnapshot(gh, tag);
  const hash = verifyDraft(gh, plan, run, draft);
  log("已核对四个附件及 CI 验签产物。SHA-256  " + hash);
  log("发布草稿 " + tag + "  " + plan.sha.slice(0, 12) + "\n" + draft.body);
  if (mode === "--draft" || (mode !== "--yes" && !await ask())) {
    return log("已保留草稿。继续发布请运行 " + resumeCommand);
  }

  // Development may have moved on. Only the pinned remote release must be unchanged.
  verifyOrigin(git);
  const current = findBuild(gh, plan);
  if (!current || current.databaseId !== run.databaseId || current.attempt !== run.attempt ||
      current.status !== "completed" || current.conclusion !== "success") {
    throw new Error("构建已变化，取消发布。请重新核对。");
  }
  if (remoteCommit(git, tag) !== plan.sha || !checkReleases(gh, tag) ||
      JSON.stringify(draftSnapshot(gh, tag)) !== JSON.stringify(draft)) {
    throw new Error("远端标签或草稿已变化，取消发布。请重新运行并核对。");
  }
  gh("release", "edit", tag, "--tag", tag, "--verify-tag", "--draft=false", "--latest");
  log("已发布 https://github.com/" + repo + "/releases/tag/" + tag);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  release(process.argv.slice(2)).catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
