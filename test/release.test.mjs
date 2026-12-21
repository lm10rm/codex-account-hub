import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { release } from "../scripts/release.mjs";

const version = "1.4.1", tag = "v" + version;
const repo = "https://github.com/lm10rm/codex-account-hub";
const exe = "Codex-Account-Hub_1.4.1_x64-setup.exe";
const notes = "修复退出时的路径检查。\n第二行。";
const hash = createHash("sha256").update("installer").digest("hex");

function fixture(t) {
  const temp = mkdtempSync(join(tmpdir(), "hub-test-"));
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  const dir = join(temp, "work");
  const bare = join(temp, "origin.git");
  mkdirSync(dir);
  // Never inherit a parent checkout's Git directory, index or remote configuration.
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
  const git = (...args) => execFileSync("git", args, {
    cwd: dir, encoding: "utf8", stdio: "pipe",
    env: { ...env, GIT_ALLOW_PROTOCOL: "file", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: join(temp, "gitconfig") },
  }).trim();
  git("init", "--bare", bare);
  git("init", "-b", "main");
  git("remote", "add", "origin", bare);
  git("config", "user.name", "Release test");
  git("config", "user.email", "test@example.invalid");
  mkdirSync(join(dir, "src-tauri"));
  mkdirSync(join(dir, "docs/releases"), { recursive: true });
  const write = (file, value) => writeFileSync(join(dir, file), value);
  write("package.json", JSON.stringify({ version }));
  write("package-lock.json", JSON.stringify({ version, packages: { "": { version } } }));
  write("src-tauri/tauri.conf.json", JSON.stringify({ version }));
  write("src-tauri/Cargo.toml", 'version = "1.4.1"');
  write("src-tauri/Cargo.lock", 'name = "codex-account-hub"\nversion = "1.4.1"');
  write("docs/releases/" + tag + ".md", notes);
  git("add", ".");
  git("commit", "-m", "test");
  const sha = git("rev-parse", "HEAD");
  const files = {
    [exe]: "installer",
    [exe + ".sha256"]: hash + "  " + exe + "\r\n",
    [exe + ".sig"]: "fixture-signature",
    "latest.json": JSON.stringify({
      version, notes: notes.replace("\n", "\r\n"),
      platforms: { "windows-x86_64": { signature: "fixture-signature", url: repo + "/releases/download/" + tag + "/" + exe } },
    }),
  };
  const draft = {
    databaseId: 43, tagName: tag, isDraft: true, isPrerelease: false, body: notes,
    assets: Object.keys(files).map((name, i) => ({ name, id: i + 1, size: files[name].length })),
  };
  const state = {
    pushes: 0, ghCalls: 0, edits: 0, polls: 0, questions: 0, verdict: "success",
    otherReleases: [], files, draft, overrides: {}, sha, git, write, permission: "WRITE",
  };
  const options = {
    dir, log() {}, wait: async () => {}, ask: async () => { state.questions++; return false; },
    git(...args) {
      if (args[0] === "remote" && args[1] === "get-url") return repo + ".git";
      if (args[0] === "push") {
        assert.ok(args.includes("--atomic"));
        state.pushes++;
      }
      return git(...args);
    },
    gh(...args) {
      state.ghCalls++;
      const cmd = args.slice(0, 2).join(" ");
      switch (cmd) {
        case "repo view": assert.equal(args[2], "lm10rm/codex-account-hub"); return state.permission;
        case "release list": return JSON.stringify([...state.otherReleases, ...(state.polls ? [draft] : [])]);
        case "run list": {
          assert.equal(args[args.indexOf("--commit") + 1], sha);
          assert.equal(args[args.indexOf("--event") + 1], "push");
          const matched = { headBranch: tag, headSha: sha, databaseId: 42, status: "completed", conclusion: state.verdict };
          state.polls++;
          return JSON.stringify([
            { ...matched, headBranch: "other-tag", databaseId: 40 },
            { ...matched, headSha: "other-commit", databaseId: 41 },
            ...(state.polls === 1 ? [] : [{ ...matched, status: state.polls === 2 ? "queued" : "completed" }]),
          ]);
        }
        case "release view": assert.equal(args[2], tag); return JSON.stringify(draft);
        case "run download":
        case "release download": {
          const ci = cmd === "run download";
          assert.equal(args[2], ci ? "42" : tag);
          const dest = args[args.indexOf("--dir") + 1];
          mkdirSync(dest);
          const output = ci ? files : { ...files, ...state.overrides };
          for (const [name, value] of Object.entries(output)) writeFileSync(join(dest, name), value);
          return "";
        }
        case "release edit":
          assert.deepEqual(args.slice(2), [tag, "--tag", tag, "--verify-tag", "--draft=false", "--latest"]);
          state.edits++;
          draft.isDraft = false;
          return "";
        default: assert.fail("unexpected gh command: " + args);
      }
    },
  };
  state.run = (args, extra) => release(args, { ...options, ...extra });
  return state;
}

test("local checks and invalid flags never contact GitHub or create a tag", async (t) => {
  const f = fixture(t);
  await f.run(["--check"]);
  await assert.rejects(f.run(["--draft", "--yes"]), /npm run release/);
  await assert.rejects(f.run(["--typo"]), /npm run release/);
  f.write("other", "uncommitted");
  await assert.rejects(f.run(["--yes"]), /未提交/);
  f.write("src-tauri/Cargo.toml", 'version = "1.4.0"');
  f.git("add", ".");
  f.git("commit", "-m", "mismatch");
  await assert.rejects(f.run(["--yes"]), /版本号/);
  assert.equal(f.git("tag"), "");
  assert.equal(f.ghCalls, 0);
  assert.equal(f.pushes, 0);
});

test("default decline retains draft, rerun confirms the same commit without pushing again", async (t) => {
  const f = fixture(t);
  await f.run([]);
  assert.equal(f.questions, 1);
  assert.equal(f.edits, 0);
  assert.equal(f.polls, 3);
  for (const ref of ["refs/heads/main", "refs/tags/" + tag]) {
    assert.equal(f.git("ls-remote", "origin", ref), f.sha + "\t" + ref);
  }
  await f.run([], { ask: async () => true });
  assert.equal(f.edits, 1);
  await assert.rejects(f.run(["--yes"]), /已发布/);
  assert.equal(f.edits, 1);
  assert.equal(f.pushes, 1);
});

test("a rejected main update cannot leave a release tag on the remote", async (t) => {
  const f = fixture(t);
  const ahead = f.git("commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "remote advance");
  f.git("push", "origin", ahead + ":refs/heads/main");
  await assert.rejects(f.run(["--yes"]), /git push/);
  assert.equal(f.git("ls-remote", "origin", "refs/tags/" + tag), "");
  assert.equal(f.polls, 0);
  assert.equal(f.edits, 0);
});

test("draft and explicit yes are noninteractive, even after a failed run", async (t) => {
  const f = fixture(t);
  f.verdict = "failure";
  await assert.rejects(f.run(["--yes"]), /构建未通过/);
  assert.equal(f.edits, 0);
  f.verdict = "success";
  await f.run(["--draft"]);
  assert.equal(f.edits, 0);
  await f.run(["--yes"]);
  assert.equal(f.edits, 1);
  assert.equal(f.questions, 0);
  assert.equal(f.pushes, 1);
});

test("bad draft data, release mutation or stale approval always abort publication", async (t) => {
  const f = fixture(t);
  f.overrides[exe] = "changed";
  await assert.rejects(f.run(["--yes"]), /CI 产物/);
  delete f.overrides[exe];
  const manifest = f.files["latest.json"];
  f.files["latest.json"] = manifest.replace("fixture-signature", "invalid");
  await assert.rejects(f.run(["--yes"]), /更新清单/);
  f.files["latest.json"] = manifest;
  const checksum = f.files[exe + ".sha256"];
  f.files[exe + ".sha256"] = "bad";
  await assert.rejects(f.run(["--yes"]), /SHA-256/);
  f.files[exe + ".sha256"] = checksum;
  await assert.rejects(f.run([], { ask: async () => { f.draft.assets[0].id++; return true; } }), /已变化/);
  f.draft.assets.pop();
  await assert.rejects(f.run(["--yes"]), /草稿附件/);
  assert.equal(f.edits, 0);
});

test("refuse read-only users, older releases and conflicting tags before pushing", async (t) => {
  const f = fixture(t);
  f.permission = "READ";
  await assert.rejects(f.run(["--yes"]), /写入权限/);
  f.permission = "ADMIN";
  f.otherReleases.push({ tagName: "v1.10.0" });
  await assert.rejects(f.run(["--yes"]), /更新的正式版/);
  f.otherReleases.length = 0;
  f.git("push", "origin", "HEAD:refs/tags/" + tag);
  f.git("commit", "--allow-empty", "-m", "different commit");
  await assert.rejects(f.run(["--yes"]), /远端标签/);
  f.git("tag", tag, f.sha);
  await assert.rejects(f.run(["--yes"]), /本地标签/);
  assert.equal(f.pushes, 0);
  assert.equal(f.edits, 0);
});
