use crate::app_server::AccountInfo;
use crate::{compatibility, identity, recovery};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const INDEX_VERSION: u32 = 2;
const MAX_SWITCH_BACKUPS: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAccount {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault_key: Option<String>,
    #[serde(default)]
    pub identity_pending: bool,
    // Computed for the dashboard only. Never trust or persist a previous scan.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub vault_issue: Option<String>,
    pub label: String,
    pub email: Option<String>,
    pub plan_type: Option<String>,
    pub imported_at: u64,
    #[serde(default)]
    pub is_active: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountIndex {
    version: u32,
    accounts: Vec<SavedAccount>,
}

impl Default for AccountIndex {
    fn default() -> Self {
        Self {
            version: INDEX_VERSION,
            accounts: Vec::new(),
        }
    }
}

impl SavedAccount {
    fn storage_id(&self) -> &str {
        self.vault_key.as_deref().unwrap_or(&self.id)
    }

    pub(crate) fn runtime_home(&self, dir: &Path) -> PathBuf {
        dir.join("runtime").join(self.storage_id())
    }
}

fn encrypted_path(data_dir: &Path, storage_id: &str) -> Result<PathBuf, String> {
    validate_account_id(storage_id)?;
    let path = data_dir.join("vault").join(format!("{storage_id}.dpapi"));
    crate::recovery::checked_path(&path)?;
    Ok(path)
}

fn staged_path(dir: &Path, storage: &str) -> Result<PathBuf, String> {
    validate_account_id(storage)?;
    let path = dir.join("vault").join(format!(".{storage}.deleting"));
    recovery::checked_path(&path)?;
    Ok(path)
}

fn move_without_replace(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        if unsafe {
            MoveFileExW(
                wide(from).as_ptr(),
                wide(to).as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        } != 0
        {
            return Ok(());
        }
    }
    Err("无法安全移动保险库文件，请检查并恢复，原文件已保留".into())
}

fn read_cipher(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|_| "无法读取加密账号")?;
    #[cfg(windows)]
    crate::auth_file::check_links(&file)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| "无法读取加密账号")?;
    Ok(bytes)
}

fn verified_auth(cipher: &[u8], id: &str) -> Result<Vec<u8>, String> {
    let auth = unprotect(cipher)?;
    if auth_identity(&auth)? != id {
        return Err("保存的凭据与目标账号不一致".into());
    }
    Ok(auth)
}

// Only inspect filenames and metadata on the normal path. A staged deletion
// is the sole case where recovery needs to decrypt a candidate.
pub fn check_storage(dir: &Path, row: &SavedAccount) -> Result<(), String> {
    let path = encrypted_path(dir, row.storage_id())?;
    let staged = staged_path(dir, row.storage_id())?;
    if staged.try_exists().map_err(|_| "无法检查删除暂存文件")? {
        return Err("保险库存在删除暂存文件，已保留所有副本，请检查并恢复".into());
    }
    if !path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err("保险库加密文件缺失或不可读，请核对备份后重试恢复".into());
    }
    Ok(())
}

pub fn reconcile(dir: &Path, report: &mut recovery::Report) -> Result<(), String> {
    let rows = list_accounts(dir)?;
    let root = dir.join("vault");
    recovery::checked_path(&root)?;
    let mut orphaned = 0;
    let mut staged_orphans = 0;
    if root.try_exists().map_err(|_| "无法检查保险库目录")? {
        for entry in fs::read_dir(&root).map_err(|_| "无法检查保险库目录")? {
            let name = entry
                .map_err(|_| "无法检查保险库文件")?
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase();
            let staged = name
                .strip_prefix('.')
                .and_then(|s| s.strip_suffix(".deleting"));
            let Some(key) = staged.or_else(|| name.strip_suffix(".dpapi")) else {
                continue;
            };
            if !rows
                .iter()
                .any(|r| r.storage_id().eq_ignore_ascii_case(key))
            {
                if staged.is_some() {
                    staged_orphans += 1;
                } else {
                    orphaned += 1;
                }
            }
        }
    }
    if orphaned + staged_orphans > 0 {
        report.needs_attention = true;
        report.messages.push(format!("保险库有 {orphaned} 份未关联密文、{staged_orphans} 份无索引的删除暂存。已原地保留，请核对备份。"));
    }
    for row in rows {
        let check = || -> Result<bool, String> {
            let staged = staged_path(dir, row.storage_id())?;
            if !staged.try_exists().map_err(|_| "无法核对删除暂存文件")? {
                if !row.identity_pending {
                    check_storage(dir, &row)?;
                }
                return Ok(false);
            }
            let path = encrypted_path(dir, row.storage_id())?;
            if row.identity_pending
                || path.try_exists().unwrap_or(true)
                || (row.vault_key.is_some()
                    && encrypted_path(dir, &row.id)?.try_exists().unwrap_or(true))
            {
                return Err("删除暂存与已有副本或待核验记录冲突，已保留原件".into());
            }
            let auth = verified_auth(&read_cipher(&staged)?, &row.id)
                .map_err(|_| "删除暂存身份无法核对，原件已保留")?;
            if row.vault_key.is_some() && identity::legacy_key(&auth) != row.vault_key {
                return Err("删除暂存与旧存储键不符，原件已保留".into());
            }
            move_without_replace(&staged, &path)?;
            Ok(true)
        };
        let code = &row.id[row.id.len() - 6..];
        match check() {
            Ok(true) => report
                .messages
                .push(format!("账号 …{code} 的删除未提交，已恢复加密文件。")),
            Ok(false) => {}
            Err(error) => {
                report.needs_attention = true;
                report.messages.push(format!("账号 …{code}：{error}。"));
            }
        }
    }
    Ok(())
}

// Only the index changes. V1 ciphertext files keep their names, so a failed migration
// has no half-renamed files to recover. Ambiguous entries remain visible and locked.
pub fn migrate(data_dir: &Path) -> Result<Option<String>, String> {
    let mut index = read_any_index(data_dir)?;
    let retry = index.version == INDEX_VERSION;
    if retry && !index.accounts.iter().any(|a| a.identity_pending) {
        return Ok(None);
    }
    let keys: Vec<_> = index
        .accounts
        .iter()
        .map(|row| {
            if retry && (!row.identity_pending || row.vault_key.is_some()) {
                return None;
            }
            let bytes = read_cipher(&encrypted_path(data_dir, &row.id).ok()?).ok()?;
            let auth = unprotect(&bytes).ok()?;
            if identity::legacy_key(&auth).as_deref() != Some(&row.id) {
                return None;
            }
            auth_identity(&auth).ok()
        })
        .collect();
    let mut locked = 0;
    let mut changed = false;
    let old_ids: Vec<_> = index.accounts.iter().map(|a| a.id.clone()).collect();
    for (row, key) in index.accounts.iter_mut().zip(keys.iter()) {
        if retry && !row.identity_pending {
            continue;
        }
        row.is_active = false;
        if let Some(new_id) = key
            && keys.iter().filter(|k| *k == key).count() == 1
            && !old_ids.contains(new_id)
        {
            row.vault_key = Some(std::mem::replace(&mut row.id, new_id.clone()));
            row.identity_pending = false;
            changed = true;
        } else {
            row.identity_pending = true;
            locked += 1;
        }
    }
    if retry && !changed {
        return Ok(None);
    }
    index.version = INDEX_VERSION;
    write_index(data_dir, &index)?;
    Ok(Some(format!(
        "旧账号索引已升级，保留原加密文件。{} 个账号可用，{} 个需核验。",
        index.accounts.len() - locked,
        locked
    )))
}

pub fn find_account(data_dir: &Path, id: &str) -> Result<SavedAccount, String> {
    validate_account_id(id)?;
    let row = list_accounts(data_dir)?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or("找不到这个保险库账号")?;
    if row.identity_pending {
        return Err("旧账号身份待核验，请在官方页面重新添加，原密文保留".into());
    }
    check_storage(data_dir, &row)?;
    Ok(row)
}

pub fn list_accounts(data_dir: &Path) -> Result<Vec<SavedAccount>, String> {
    Ok(read_index(data_dir)?.accounts)
}

pub fn current_identity(codex_home: &str) -> Result<identity::Identity, String> {
    let bytes = read_optional_auth(codex_home)?.ok_or("当前认证文件不存在")?;
    identity::parse(&bytes)
}
pub fn current_account_id(codex_home: &str) -> Result<String, String> {
    Ok(current_identity(codex_home)?.key)
}

pub fn isolated_account_id(home: &Path) -> Result<String, String> {
    current_account_id(home.to_str().ok_or("认证目录不是有效路径")?)
}

fn alias(value: &str) -> Result<Option<String>, String> {
    let value = value.trim();
    if value.chars().count() > 80 || value.chars().any(char::is_control) {
        return Err("账号别名限单行，最多 80 个字符".into());
    }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

pub fn rename_account(
    data_dir: &Path,
    account_id: &str,
    label: &str,
) -> Result<SavedAccount, String> {
    validate_account_id(account_id)?;
    let label = alias(label)?;

    let mut index = read_index(data_dir)?;
    let account = index
        .accounts
        .iter_mut()
        .find(|account| account.id == account_id)
        .ok_or_else(|| "找不到这个保险库账号".to_string())?;
    if account.identity_pending {
        return Err("待核验账号暂不能修改".into());
    }
    check_storage(data_dir, account)?;
    account.label =
        label.unwrap_or_else(|| account.email.clone().unwrap_or_else(|| "Codex 账号".into()));
    let updated = account.clone();
    write_index(data_dir, &index)?;
    Ok(updated)
}

pub fn delete_account(
    data_dir: &Path,
    account_id: &str,
    current_account_id: Option<&str>,
) -> Result<bool, String> {
    validate_account_id(account_id)?;
    if current_account_id == Some(account_id) {
        return Err("不能删除当前正在使用的账号，请先切换到其他账号".to_string());
    }

    let mut index = read_index(data_dir)?;
    let position = index
        .accounts
        .iter()
        .position(|account| account.id == account_id)
        .ok_or_else(|| "找不到这个保险库账号".to_string())?;
    let row = &index.accounts[position];
    if row.identity_pending {
        return Err("待核验账号暂不能删除，原密文已保留".into());
    }
    let storage = row.storage_id();
    check_storage(data_dir, row)?;
    let vault_path = encrypted_path(data_dir, storage)?;
    let staged_path = staged_path(data_dir, storage)?;
    let original = read_cipher(&vault_path)?;
    verified_auth(&original, account_id)?;
    let runtime_path = row.runtime_home(data_dir);
    recovery::checked_path(&runtime_path)?;
    if runtime_path.exists() {
        crate::recovery::ensure_idle(&runtime_path)?;
        remove_plain_auth(&runtime_path)?;
        fs::remove_dir_all(&runtime_path)
            .map_err(|error| format!("无法清理账号运行目录：{error}"))?;
    }
    move_without_replace(&vault_path, &staged_path)?;

    index.accounts.remove(position);
    if let Err(error) = write_index(data_dir, &index) {
        move_without_replace(&staged_path, &vault_path)?;
        return Err(error);
    }
    // The index has committed. A leftover is a cleanup warning, not a failed deletion.
    #[cfg(windows)]
    return Ok(crate::auth_file::remove_verified(&staged_path, &original).is_err());
    #[cfg(not(windows))]
    Ok(true)
}

pub fn prepare_isolated_home(data_dir: &Path, account_id: &str) -> Result<PathBuf, String> {
    validate_account_id(account_id)?;
    let home = find_account(data_dir, account_id)?.runtime_home(data_dir);
    crate::recovery::ensure_idle(&home)?;
    compatibility::writable(home.to_str().ok_or("隔离目录无效")?)?;
    finish_isolated_home(data_dir, account_id, &home)?;
    let auth = load_saved_auth(data_dir, account_id)?;
    fs::create_dir_all(&home).map_err(|error| format!("无法创建隔离运行目录：{error}"))?;
    replace_auth_file(&home.join("auth.json"), &auth)?;
    Ok(home)
}

pub fn ensure_new_login(data_dir: &Path, home: &str, id: &str) -> Result<(), String> {
    compatibility::writable(home)?;
    if list_accounts(data_dir)?.iter().any(|row| row.id == id) {
        return Err("此账号已保存。请在对应账号的菜单中选择“重新授权”，原凭据未被覆盖。".into());
    }
    if current_account_id(home).as_deref() == Ok(id) {
        return Err("这是正在使用的账号，请先导入当前账号，再选择重新授权。".into());
    }
    Ok(())
}

pub fn verify_saved_target(data_dir: &Path, id: &str) -> Result<(), String> {
    let row = find_account(data_dir, id)?;
    finish_isolated_home(data_dir, id, &row.runtime_home(data_dir))?;
    load_saved_auth(data_dir, id).map(|_| ())
}

pub fn checked_switch(
    data_dir: &Path,
    id: &str,
    home: &str,
    expected: Option<Vec<u8>>,
) -> Result<bool, String> {
    let _lock = compatibility::commit_lock(home)?;
    compatibility::writable(home)?;
    recovery::ensure_no_pending(data_dir)?;
    if read_optional_auth(home)? != expected {
        return Err("切换准备期间登录已变化，已保留外部变更，请刷新后重试".into());
    }
    verify_saved_target(data_dir, id)?;
    save_current_before_switch(data_dir, home, id)?;
    if read_optional_auth(home)? != expected {
        return Err("切换期间登录已变化，已保留外部变更，请刷新后重试".into());
    }
    activate_account(data_dir, id, home)
}

pub fn activate_account(
    data_dir: &Path,
    account_id: &str,
    codex_home: &str,
) -> Result<bool, String> {
    let row = find_account(data_dir, account_id)?;
    finish_isolated_home(data_dir, account_id, &row.runtime_home(data_dir))?;
    let target_auth = load_saved_auth(data_dir, account_id)?;
    replace_current_auth(data_dir, codex_home, &target_auth, account_id, false)
}

pub(crate) fn read_optional_auth(codex_home: &str) -> Result<Option<Vec<u8>>, String> {
    let auth_path = Path::new(codex_home).join("auth.json");
    recovery::checked_path(&auth_path)?;
    match fs::File::open(auth_path) {
        Ok(mut file) => {
            #[cfg(windows)]
            crate::auth_file::check_links(&file)?;
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes)
                .map_err(|_| "无法读取当前认证文件")?;
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("无法读取当前认证文件：{error}")),
    }
}

pub(crate) fn same_tokens(a: &[u8], b: &[u8]) -> bool {
    let tokens = |raw: &[u8]| {
        serde_json::from_slice::<serde_json::Value>(raw)
            .ok()?
            .get("tokens")
            .cloned()
    };
    a == b || tokens(a).is_some_and(|v| Some(v) == tokens(b))
}

pub fn needs_sync(dir: &Path, id: &str, current: &[u8]) -> bool {
    !load_saved_auth(dir, id).is_ok_and(|saved| same_tokens(&saved, current))
}

// Only after a successful usage query. A different or unknown session must
// be confirmed, even when both logins have the same user and workspace.
pub fn sync_rotation(dir: &Path, home: &str, before: &[u8], after: &[u8]) -> Result<bool, String> {
    let identity = identity::parse(after)?;
    if identity.session.is_none() || identity != identity::parse(before)? {
        return Ok(false);
    }
    let saved = load_saved_auth(dir, &identity.key)?;
    if identity != identity::parse(&saved)? || same_tokens(&saved, after) {
        return Ok(false);
    }
    if !same_tokens(&saved, before) || same_tokens(before, after) {
        let stamp = |auth: &[u8]| {
            serde_json::from_slice::<serde_json::Value>(auth)
                .ok()?
                .get("last_refresh")
                .and_then(identity::timestamp)
        };
        if !matches!((stamp(&saved),stamp(after)),(Some(a),Some(b)) if b>a) {
            return Ok(false);
        }
    }
    let _lock = compatibility::commit_lock(home)?;
    compatibility::writable(home)?;
    recovery::ensure_no_pending(dir)?;
    if read_optional_auth(home)?.as_deref() != Some(after)
        || load_saved_auth(dir, &identity.key)? != saved
    {
        return Ok(false);
    }
    let row = find_account(dir, &identity.key)?;
    recovery::ensure_idle(&row.runtime_home(dir))?;
    if recovery::has_isolated_leftovers(&row.runtime_home(dir)) {
        return Ok(false);
    }
    atomic_write(&encrypted_path(dir, row.storage_id())?, &protect(after)?)?;
    Ok(true)
}

pub fn detachable_auth(dir: &Path, home: &str, id: &str) -> Result<Vec<u8>, String> {
    let auth = read_optional_auth(home)?.ok_or("当前未登录")?;
    if auth_identity(&auth)? != id {
        return Err("登录已变化，请刷新后重试".into());
    }
    let row = find_account(dir, id)?;
    if recovery::has_isolated_leftovers(&row.runtime_home(dir)) {
        return Err("请先检查并恢复隔离目录".into());
    }
    if needs_sync(dir, id, &auth) {
        return Err("当前登录与已保存授权不同，请先更新已保存授权".into());
    }
    Ok(auth)
}

pub fn detach(dir: &Path, home: &str, id: &str, expected: &[u8]) -> Result<(), String> {
    let _lock = compatibility::commit_lock(home)?;
    compatibility::writable(home)?;
    recovery::ensure_no_pending(dir)?;
    if detachable_auth(dir, home, id)? != expected {
        return Err("当前登录已变化，未退出".into());
    }
    if load_saved_auth(dir, id)? != expected {
        let row = find_account(dir, id)?;
        atomic_write(&encrypted_path(dir, row.storage_id())?, &protect(expected)?)?;
    }
    if load_saved_auth(dir, id)? != expected {
        return Err("加密授权回读失败，未退出".into());
    }
    #[cfg(windows)]
    return crate::auth_file::remove_verified(&Path::new(home).join("auth.json"), expected);
    #[cfg(not(windows))]
    Err("当前系统不支持本机退出".into())
}

// A missing/damaged active login must not prevent recovery from the vault.
// Never import the target's old active credentials over its saved authorization.
pub fn save_current_before_switch(
    data_dir: &Path,
    codex_home: &str,
    target_id: &str,
) -> Result<(), String> {
    if let Some(auth) = read_optional_auth(codex_home)?
        && validate_auth(&auth).is_ok()
        && let Ok(current_id) = auth_identity(&auth)
        && current_id != target_id
    {
        if list_accounts(data_dir)?.iter().any(|a| a.id == current_id)
            && needs_sync(data_dir, &current_id, &auth)
        {
            return Err("当前登录与已保存授权不同，请先更新已保存授权".into());
        }
        import_current(data_dir, codex_home, None, None)?;
    }
    Ok(())
}

pub fn complete_reauthorization(
    data_dir: &Path,
    codex_home: &str,
    login_home: &Path,
    account_id: &str,
    account: Option<AccountInfo>,
    expected: Option<&[u8]>,
) -> Result<crate::LoginOutcome, String> {
    let _lock = compatibility::commit_lock(codex_home)?;
    compatibility::writable(codex_home)?;
    recovery::ensure_no_pending(data_dir)?;
    let auth = read_optional_auth(login_home.to_str().ok_or("隔离登录目录无效")?)?
        .ok_or("无法读取登录认证文件")?;
    validate_auth(&auth)?;
    if auth_identity(&auth)? != account_id {
        return Err("登录的不是所选账号，已取消覆盖；请用该账号重新登录".into());
    }
    load_saved_auth(data_dir, account_id)?;
    let is_current = compatibility::inspect(codex_home).current.as_deref() == Some(account_id);
    if is_current && read_optional_auth(codex_home)?.as_deref() != expected {
        return Err("重新授权期间当前登录已变化，已保留外部登录，请刷新后重试".into());
    }
    if is_current {
        // Update the active file first: on failure, the vault still matches it.
        // A subsequent switch must never overwrite new authorization with the old file.
        replace_current_auth(data_dir, codex_home, &auth, account_id, true)?;
    }
    let saved = import_current(
        data_dir,
        login_home.to_str().ok_or("隔离登录目录不是有效路径")?,
        account,
        None,
    )
    .map_err(|error| {
        if is_current {
            format!("当前登录已更新，但保险库保存失败，请点击检查并恢复：{error}")
        } else {
            error
        }
    })?;
    Ok(crate::LoginOutcome {
        account: saved,
        current_auth_updated: is_current,
        cleanup_pending: is_current && recovery::finish(data_dir).is_err(),
    })
}

// Success means the write was verified. The flag reports pending journal cleanup.
fn replace_current_auth(
    data_dir: &Path,
    codex_home: &str,
    target_auth: &[u8],
    account_id: &str,
    require_same_account: bool,
) -> Result<bool, String> {
    replace_current_auth_verified(
        data_dir,
        codex_home,
        target_auth,
        account_id,
        require_same_account,
        |path| {
            let activated = fs::read(path).map_err(|error| format!("无法验证切换结果：{error}"))?;
            validate_auth(&activated)?;
            if activated == target_auth && auth_identity(&activated)? == account_id {
                Ok(())
            } else {
                Err("切换后账号身份不一致".into())
            }
        },
    )
}

fn replace_current_auth_verified(
    data_dir: &Path,
    codex_home: &str,
    target_auth: &[u8],
    account_id: &str,
    require_same_account: bool,
    verify: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    compatibility::writable(codex_home)?;
    crate::recovery::ensure_no_pending(data_dir)?;
    validate_auth(target_auth)?;
    if auth_identity(target_auth)? != account_id {
        return Err("保存的凭据与目标账号不一致，已取消写入".into());
    }
    let auth_path = Path::new(codex_home).join("auth.json");
    let current_auth = read_optional_auth(codex_home)?;
    if require_same_account
        && current_auth
            .as_deref()
            .and_then(|auth| auth_identity(auth).ok())
            .as_deref()
            != Some(account_id)
    {
        return Err("当前登录已发生变化，已取消写入，请重试".into());
    }
    if current_auth.as_deref() == Some(target_auth) {
        return Ok(false);
    }

    if let Some(auth) = &current_auth {
        let current_id = auth_identity(auth).unwrap_or_else(|_| "unrecognized".into());
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let backup_path = data_dir
            .join("switch-backups")
            .join(format!("{}-{nonce}-{current_id}.dpapi", now_seconds()));
        atomic_write(&backup_path, &protect(auth)?)?;
        prune_switch_backups(data_dir, MAX_SWITCH_BACKUPS)?;
    }
    if read_optional_auth(codex_home)? != current_auth {
        return Err("当前登录已发生变化，已取消写入，请重试".into());
    }

    crate::recovery::begin(
        data_dir,
        codex_home,
        target_auth,
        account_id,
        current_auth.clone(),
    )?;
    if read_optional_auth(codex_home)? != current_auth {
        recovery::finish(data_dir)?;
        return Err("提交前登录已变化，已停止写入".into());
    }
    if let Err(error) = replace_auth_file(&auth_path, target_auth) {
        if read_optional_auth(codex_home).ok() == Some(current_auth.clone()) {
            let _ = crate::recovery::finish(data_dir);
        }
        return Err(error);
    }
    let verification = verify(&auth_path);
    if let Err(error) = verification {
        if read_optional_auth(codex_home)?.as_deref() != Some(target_auth) {
            crate::recovery::finish(data_dir)?;
            return Err("认证校验期间检测到外部变更，已保留新状态，未强行回滚".into());
        }
        let recovery = match &current_auth {
            Some(auth) => replace_auth_file(&auth_path, auth),
            None => fs::remove_file(&auth_path).map_err(|error| error.to_string()),
        };
        recovery.map_err(|recovery| format!("{error}；恢复原认证失败：{recovery}"))?;
        crate::recovery::finish(data_dir)
            .map_err(|error| format!("原认证已恢复，但恢复记录清理失败：{error}"))?;
        return Err(format!("{error}；已恢复原认证状态"));
    }
    // Reauthorization keeps its journal until both the main login and vault are committed.
    Ok(!require_same_account && recovery::finish(data_dir).is_err())
}

pub fn finish_isolated_home(data_dir: &Path, account_id: &str, home: &Path) -> Result<(), String> {
    validate_account_id(account_id)?;
    recovery::ensure_idle(home)?;
    let auth_path = home.join("auth.json");
    if !auth_path.try_exists().map_err(|_| "无法检查隔离认证状态")? {
        return Ok(());
    }
    let row = list_accounts(data_dir)?
        .into_iter()
        .find(|a| a.storage_id() == account_id || a.id == account_id)
        .ok_or("隔离认证不属于已保存的账号，已保留文件")?;
    if row.identity_pending || row.runtime_home(data_dir) != home {
        return Err("隔离认证身份待核验，已保留文件".into());
    }
    let auth = read_optional_auth(home.to_str().ok_or("隔离目录无效")?)?.ok_or("隔离认证已变化")?;
    let previous = load_saved_auth(data_dir, &row.id)?;
    if identity::parse(&previous)? != identity::parse(&auth)? {
        return Err("隔离凭据与目标账号或登录会话不一致，已取消回写".into());
    }
    if previous != auth {
        atomic_write(
            &encrypted_path(data_dir, row.storage_id())?,
            &protect(&auth)?,
        )?;
    }
    fs::remove_file(&auth_path).map_err(|error| format!("无法清理临时认证文件：{error}"))
}

pub fn remove_plain_auth(home: &Path) -> Result<(), String> {
    let auth_path = home.join("auth.json");
    if auth_path.exists() {
        fs::remove_file(&auth_path).map_err(|error| format!("无法清理临时认证文件：{error}"))?;
    }
    Ok(())
}

pub fn import_current(
    data_dir: &Path,
    codex_home: &str,
    account: Option<AccountInfo>,
    label: Option<String>,
) -> Result<SavedAccount, String> {
    let auth = read_optional_auth(codex_home)?.ok_or("无法读取当前认证文件")?;
    store_auth(data_dir, &auth, account, label, false)
}

// Commit exactly the verified bytes. An external backup must never take the
// update branch, even if an account appeared since the preview.
pub(crate) fn import_new_backup(
    data_dir: &Path,
    auth: &[u8],
    account: AccountInfo,
    label: Option<String>,
) -> Result<SavedAccount, String> {
    store_auth(data_dir, auth, Some(account), label, true)
}

fn store_auth(
    data_dir: &Path,
    auth: &[u8],
    account: Option<AccountInfo>,
    label: Option<String>,
    insert_only: bool,
) -> Result<SavedAccount, String> {
    let id = auth_identity(auth)?;
    let mut index = read_index(data_dir)?;
    let existing = index.accounts.iter().find(|value| value.id == id).cloned();
    if insert_only && existing.is_some() {
        return Err("账号已经存在，未覆盖已保存授权".into());
    }
    let email = account
        .as_ref()
        .and_then(|value| value.email.clone())
        .or_else(|| existing.as_ref().and_then(|value| value.email.clone()));
    let plan_type = account
        .as_ref()
        .and_then(|value| value.plan_type.clone())
        .or_else(|| existing.as_ref().and_then(|value| value.plan_type.clone()));
    let default_label = email.clone().unwrap_or_else(|| "Codex 账号".to_string());
    let requested_label = alias(label.as_deref().unwrap_or_default())?;
    let existing_label = existing
        .as_ref()
        .filter(|a| a.label != a.email.as_deref().unwrap_or("Codex 账号"))
        .map(|a| a.label.clone());
    let clean_label = requested_label.or(existing_label).unwrap_or(default_label);

    let saved = SavedAccount {
        id: id.clone(),
        vault_key: existing.as_ref().and_then(|row| row.vault_key.clone()),
        identity_pending: false,
        vault_issue: None,
        label: clean_label,
        email,
        plan_type,
        imported_at: now_seconds(),
        is_active: false,
    };
    if existing.as_ref().is_some_and(|a| a.identity_pending)
        || index
            .accounts
            .iter()
            .any(|a| a.id != id && a.storage_id() == saved.storage_id())
    {
        return Err("账号身份与旧记录冲突，未覆盖任何文件".into());
    }
    let ciphertext = encrypted_path(data_dir, saved.storage_id())?;
    let previous = if existing.is_some() {
        check_storage(data_dir, &saved)?;
        finish_isolated_home(data_dir, &id, &saved.runtime_home(data_dir))?;
        let bytes = read_cipher(&ciphertext)?;
        verified_auth(&bytes, &id)?;
        Some(bytes)
    } else {
        if ciphertext.try_exists().unwrap_or(true)
            || staged_path(data_dir, saved.storage_id())?
                .try_exists()
                .unwrap_or(true)
        {
            return Err("存在未关联的保险库文件，请先保留并核验原数据".into());
        }
        finish_isolated_home(data_dir, &id, &saved.runtime_home(data_dir))?;
        None
    };
    if let Some(existing) = index.accounts.iter_mut().find(|value| value.id == id) {
        *existing = saved.clone();
    } else {
        index.accounts.push(saved.clone());
    }
    atomic_write(&ciphertext, &protect(auth)?)?;
    if let Err(error) = write_index(data_dir, &index) {
        match previous {
            Some(bytes) => atomic_write(&ciphertext, &bytes)?,
            None => fs::remove_file(ciphertext).map_err(|_| "无法回退未提交的保险库文件")?,
        }
        return Err(error);
    }
    Ok(saved)
}

pub(crate) fn validate_auth(bytes: &[u8]) -> Result<(), String> {
    identity::parse(bytes).map(|_| ())
}

pub(crate) fn auth_identity(bytes: &[u8]) -> Result<String, String> {
    Ok(identity::parse(bytes)?.key)
}

fn validate_account_id(account_id: &str) -> Result<(), String> {
    if account_id.len() == 24 && account_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("账号 ID 格式无效".to_string())
    }
}

pub(crate) fn load_saved_auth(data_dir: &Path, account_id: &str) -> Result<Vec<u8>, String> {
    validate_account_id(account_id)?;
    let row = find_account(data_dir, account_id)?;
    let encrypted_path = encrypted_path(data_dir, row.storage_id())?;
    verified_auth(&read_cipher(&encrypted_path)?, account_id)
}

fn read_index(data_dir: &Path) -> Result<AccountIndex, String> {
    let index = read_any_index(data_dir)?;
    if index.version != INDEX_VERSION {
        return Err("账号索引尚未完成迁移，请重试恢复".into());
    }
    Ok(index)
}

fn read_any_index(data_dir: &Path) -> Result<AccountIndex, String> {
    let path = index_path(data_dir);
    recovery::checked_path(&path)?;
    if !path.try_exists().map_err(|_| "无法访问账号索引")? {
        return Ok(AccountIndex::default());
    }
    let bytes = fs::read(&path).map_err(|error| format!("无法读取账号索引：{error}"))?;
    let index: AccountIndex =
        serde_json::from_slice(&bytes).map_err(|error| format!("账号索引损坏：{error}"))?;
    let mut ids = std::collections::HashSet::new();
    let mut storage = std::collections::HashSet::new();
    for row in &index.accounts {
        if index.version == 1 && row.vault_key.is_some() {
            return Err("旧账号索引包含未知密文位置".into());
        }
        validate_account_id(&row.id)?;
        validate_account_id(row.storage_id())?;
        if !ids.insert(row.id.to_lowercase()) || !storage.insert(row.storage_id().to_lowercase()) {
            return Err("账号索引存在重复标识，请先恢复索引".into());
        }
    }
    if !matches!(index.version, 1 | INDEX_VERSION) {
        return Err(format!("不支持的账号索引版本：{}", index.version));
    }
    Ok(index)
}

fn write_index(data_dir: &Path, index: &AccountIndex) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|error| format!("无法创建应用数据目录：{error}"))?;
    let bytes = serde_json::to_vec_pretty(index).map_err(|error| error.to_string())?;
    atomic_write(&index_path(data_dir), &bytes)
}

fn index_path(data_dir: &Path) -> PathBuf {
    data_dir.join("accounts.json")
}

fn prune_switch_backups(data_dir: &Path, keep: usize) -> Result<(), String> {
    let backup_dir = data_dir.join("switch-backups");
    if !backup_dir.exists() {
        return Ok(());
    }
    recovery::checked_path(&backup_dir)?;
    let mut backups = fs::read_dir(&backup_dir)
        .map_err(|error| format!("无法读取切换备份目录：{error}"))?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|value| value == "dpapi")
        })
        .collect::<Vec<_>>();
    backups.sort_by_key(|entry| std::cmp::Reverse(entry.file_name()));
    for backup in backups.into_iter().skip(keep) {
        fs::remove_file(backup.path()).map_err(|error| format!("无法轮换切换备份：{error}"))?;
    }
    Ok(())
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::fs::OpenOptions;
    use std::io::Write;

    recovery::checked_path(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| "目标文件没有父目录".to_string())?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temp = parent.join(format!(
        ".{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    if temp.exists() {
        fs::remove_file(&temp).map_err(|error| format!("无法清理旧临时文件：{error}"))?;
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .map_err(|error| format!("写入临时文件失败：{error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("写入临时文件失败：{error}"))?;
    file.sync_all()
        .map_err(|error| format!("同步临时文件失败：{error}"))?;
    drop(file);

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        let source: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
        let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            let _ = fs::remove_file(&temp);
            return Err(format!("原子提交账号文件失败：{code}"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if path.exists() {
            fs::remove_file(path).map_err(|error| format!("无法更新账号文件：{error}"))?;
        }
        fs::rename(&temp, path).map_err(|error| format!("提交账号文件失败：{error}"))
    }
}

#[cfg(windows)]
pub(crate) fn replace_auth_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let parent = path
        .parent()
        .ok_or_else(|| "认证文件没有父目录".to_string())?;
    fs::create_dir_all(parent).map_err(|error| format!("无法创建认证目录：{error}"))?;
    recovery::checked_path(path)?;
    let temp = parent.join(".auth.json.codex-account-hub.tmp");
    recovery::checked_path(&temp)?;
    if temp.exists() {
        fs::remove_file(&temp).map_err(|error| format!("无法清理旧切换临时文件：{error}"))?;
    }
    let mut file = crate::auth_file::create_temp(path, &temp)?;
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&temp);
        return Err(format!("无法提交切换临时文件：{e}"));
    }

    let source: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        let _ = fs::remove_file(&temp);
        return Err(format!("原子替换认证文件失败：{code}"));
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn replace_auth_file(_path: &Path, _bytes: &[u8]) -> Result<(), String> {
    Err("账号切换当前只支持 Windows".to_string())
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(windows)]
pub(crate) fn protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plaintext
            .len()
            .try_into()
            .map_err(|_| "认证文件过大".to_string())?,
        pbData: plaintext.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!("Windows DPAPI 加密失败：{}", unsafe {
            GetLastError()
        }));
    }
    let encrypted =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(encrypted)
}

#[cfg(windows)]
pub(crate) fn unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: ciphertext
            .len()
            .try_into()
            .map_err(|_| "加密账号文件过大".to_string())?,
        pbData: ciphertext.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!("Windows DPAPI 解密失败：{}", unsafe {
            GetLastError()
        }));
    }
    let plaintext =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(plaintext)
}

#[cfg(not(windows))]
pub(crate) fn protect(_plaintext: &[u8]) -> Result<Vec<u8>, String> {
    Err("账号保险库当前只支持 Windows DPAPI".to_string())
}

#[cfg(not(windows))]
pub(crate) fn unprotect(_ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    Err("账号保险库当前只支持 Windows DPAPI".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    struct Fixture(PathBuf);

    #[cfg(windows)]
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "codex-hub-recovery-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn home(&self, name: &str, auth: &[u8]) -> PathBuf {
            let home = self.0.join(name);
            fs::create_dir_all(&home).unwrap();
            fs::write(home.join("auth.json"), auth).unwrap();
            home
        }
    }

    #[cfg(windows)]
    impl Drop for Fixture {
        fn drop(&mut self) {
            assert_eq!(self.0.parent(), Some(std::env::temp_dir().as_path()));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(windows)]
    const OLD: &[u8] = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"fixture-old","account_id":"fixture-a"}}"#;
    #[cfg(windows)]
    const NEW: &[u8] = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"fixture-renewed","account_id":"fixture-a"}}"#;
    #[cfg(windows)]
    const OTHER: &[u8] = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"fixture-other","account_id":"fixture-b"}}"#;

    #[cfg(windows)]
    #[test]
    fn detach_keeps_only_the_verified_encrypted_login_and_allows_restore() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let home = main.to_str().unwrap();
        let saved = import_current(&fixture.0, home, None, None).unwrap();
        let expected = detachable_auth(&fixture.0, home, &saved.id).unwrap();
        detach(&fixture.0, home, &saved.id, &expected).unwrap();
        assert!(read_optional_auth(home).unwrap().is_none());
        assert_eq!(load_saved_auth(&fixture.0, &saved.id).unwrap(), OLD);
        checked_switch(&fixture.0, &saved.id, home, None).unwrap();
        assert_eq!(read_optional_auth(home).unwrap().unwrap(), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn changed_or_unreadable_authorizations_are_not_overwritten_or_detached() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let home = main.to_str().unwrap();
        let saved = import_current(&fixture.0, home, None, None).unwrap();
        for altered in [OTHER, NEW, b"broken"] {
            fs::write(main.join("auth.json"), altered).unwrap();
            assert!(detach(&fixture.0, home, &saved.id, OLD).is_err());
            assert_eq!(read_optional_auth(home).unwrap().unwrap(), altered);
            assert_eq!(load_saved_auth(&fixture.0, &saved.id).unwrap(), OLD);
        }
        fs::write(main.join("auth.json"), NEW).unwrap();
        assert!(save_current_before_switch(&fixture.0, home, "other").is_err());
        assert_eq!(load_saved_auth(&fixture.0, &saved.id).unwrap(), OLD);
        fs::write(main.join("auth.json"), OLD).unwrap();
        fs::write(
            encrypted_path(&fixture.0, saved.storage_id()).unwrap(),
            b"invalid",
        )
        .unwrap();
        assert!(detach(&fixture.0, home, &saved.id, OLD).is_err());
        assert_eq!(read_optional_auth(home).unwrap().unwrap(), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn rotation_requires_same_login_and_never_replaces_another_session() {
        let fixture = Fixture::new();
        let first = identity::fixture("user", "work", "one");
        let main = fixture.home("main", &first);
        let home = main.to_str().unwrap();
        let saved = import_current(&fixture.0, home, None, None).unwrap();
        let other = identity::fixture("user", "work", "two");
        fs::write(main.join("auth.json"), &other).unwrap();
        assert!(!sync_rotation(&fixture.0, home, &other, &other).unwrap());
        assert!(needs_sync(&fixture.0, &saved.id, &other));
        assert_eq!(load_saved_auth(&fixture.0, &saved.id).unwrap(), first);
        let mut rotated: serde_json::Value = serde_json::from_slice(&first).unwrap();
        rotated["tokens"]["access_token"] = "new".into();
        let new = serde_json::to_vec(&rotated).unwrap();
        assert!(!sync_rotation(&fixture.0, home, &first, &new).unwrap());
        fs::write(main.join("auth.json"), &new).unwrap();
        assert!(sync_rotation(&fixture.0, home, &first, &new).unwrap());
        assert_eq!(load_saved_auth(&fixture.0, &saved.id).unwrap(), new);
        assert!(!needs_sync(&fixture.0, &saved.id, &new));
    }

    #[cfg(windows)]
    #[test]
    fn interrupted_reauthorization_recovers_vault_before_next_switch() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let account = import_current(&fixture.0, main.to_str().unwrap(), None, None).unwrap();
        let isolated = prepare_isolated_home(&fixture.0, &account.id).unwrap();
        replace_current_auth(&fixture.0, main.to_str().unwrap(), NEW, &account.id, true).unwrap();
        assert_eq!(load_saved_auth(&fixture.0, &account.id).unwrap(), OLD);
        assert!(activate_account(&fixture.0, &account.id, main.to_str().unwrap()).is_err());
        let report = crate::recovery::run(&fixture.0, Ok(main.to_str().unwrap().into()));
        assert!(!report.needs_attention);
        assert_eq!(load_saved_auth(&fixture.0, &account.id).unwrap(), NEW);
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), NEW);
        assert!(!isolated.join("auth.json").exists());
    }

    #[cfg(windows)]
    #[test]
    fn failed_vault_write_preserves_refreshed_auth_until_query_retry() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let account = import_current(&fixture.0, main.to_str().unwrap(), None, None).unwrap();
        let isolated = prepare_isolated_home(&fixture.0, &account.id).unwrap();
        fs::write(isolated.join("auth.json"), NEW).unwrap();
        let blocked = fixture
            .0
            .join("vault")
            .join(format!(".{}.dpapi.tmp", account.id));
        fs::create_dir(&blocked).unwrap();
        assert!(finish_isolated_home(&fixture.0, &account.id, &isolated).is_err());
        assert!(prepare_isolated_home(&fixture.0, &account.id).is_err());
        assert_eq!(fs::read(isolated.join("auth.json")).unwrap(), NEW);
        fs::remove_dir(blocked).unwrap();
        prepare_isolated_home(&fixture.0, &account.id).unwrap();
        assert_eq!(load_saved_auth(&fixture.0, &account.id).unwrap(), NEW);
        assert_eq!(fs::read(isolated.join("auth.json")).unwrap(), NEW);
    }

    #[cfg(windows)]
    #[test]
    fn restores_original_state_after_post_write_verification_errors() {
        let fixture = Fixture::new();
        let target_id = auth_identity(NEW).unwrap();
        for (index, failure) in [
            "无法读取认证文件",
            "当前 auth.json 不是有效 JSON",
            "身份不一致",
        ]
        .iter()
        .enumerate()
        {
            let main = fixture.home(&format!("main-{index}"), OLD);
            let error = replace_current_auth_verified(
                &fixture.0,
                main.to_str().unwrap(),
                NEW,
                &target_id,
                false,
                |path| {
                    assert_eq!(fs::read(path).unwrap(), NEW);
                    Err(failure.to_string())
                },
            )
            .unwrap_err();
            assert!(error.contains("已恢复原认证状态"));
            assert_eq!(fs::read(main.join("auth.json")).unwrap(), OLD);
        }
        let missing = fixture.0.join("missing");
        assert!(
            replace_current_auth_verified(
                &fixture.0,
                missing.to_str().unwrap(),
                NEW,
                &target_id,
                false,
                |_| Err("校验失败".into())
            )
            .is_err()
        );
        assert!(!missing.join("auth.json").exists());
    }

    #[cfg(windows)]
    #[test]
    fn recovery_failure_keeps_encrypted_backup_and_reports_partial_result() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let target_id = auth_identity(NEW).unwrap();
        let error = replace_current_auth_verified(
            &fixture.0,
            main.to_str().unwrap(),
            NEW,
            &target_id,
            false,
            |_| {
                fs::create_dir(main.join(".auth.json.codex-account-hub.tmp")).unwrap();
                Err("校验读取失败".into())
            },
        )
        .unwrap_err();
        assert!(error.contains("恢复原认证失败"));
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), NEW);
        let backup = fs::read_dir(fixture.0.join("switch-backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(unprotect(&fs::read(backup.path()).unwrap()).unwrap(), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn reauthorizes_current_account_and_preserves_new_credentials_across_switches() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let login = fixture.home("login", NEW);
        let other = fixture.home("other", OTHER);
        let a = import_current(
            &fixture.0,
            main.to_str().unwrap(),
            None,
            Some("工作".into()),
        )
        .unwrap();
        let b = import_current(&fixture.0, other.to_str().unwrap(), None, None).unwrap();
        let outcome = complete_reauthorization(
            &fixture.0,
            main.to_str().unwrap(),
            &login,
            &a.id,
            None,
            Some(OLD),
        )
        .unwrap();
        assert!(outcome.current_auth_updated && !outcome.cleanup_pending);
        assert_eq!(outcome.account.label, "工作");
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), NEW);
        assert_eq!(load_saved_auth(&fixture.0, &a.id).unwrap(), NEW);
        save_current_before_switch(&fixture.0, main.to_str().unwrap(), &b.id).unwrap();
        activate_account(&fixture.0, &b.id, main.to_str().unwrap()).unwrap();
        save_current_before_switch(&fixture.0, main.to_str().unwrap(), &a.id).unwrap();
        activate_account(&fixture.0, &a.id, main.to_str().unwrap()).unwrap();
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), NEW);
    }

    #[cfg(windows)]
    #[test]
    fn reauthorizing_saved_account_does_not_replace_an_external_login() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let login = fixture.home("login", NEW);
        let a = import_current(&fixture.0, main.to_str().unwrap(), None, None).unwrap();
        fs::write(main.join("auth.json"), OTHER).unwrap();
        let outcome = complete_reauthorization(
            &fixture.0,
            main.to_str().unwrap(),
            &login,
            &a.id,
            None,
            Some(OLD),
        )
        .unwrap();
        assert!(!outcome.current_auth_updated);
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), OTHER);
        assert_eq!(load_saved_auth(&fixture.0, &a.id).unwrap(), NEW);
    }

    #[cfg(windows)]
    #[test]
    fn wrong_login_and_failed_active_write_do_not_overwrite_vault() {
        let fixture = Fixture::new();
        let main = fixture.home("main", OLD);
        let login = fixture.home("login", OTHER);
        let a = import_current(&fixture.0, main.to_str().unwrap(), None, None).unwrap();
        assert!(
            complete_reauthorization(
                &fixture.0,
                main.to_str().unwrap(),
                &login,
                &a.id,
                None,
                Some(OLD)
            )
            .is_err()
        );
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), OLD);
        assert_eq!(load_saved_auth(&fixture.0, &a.id).unwrap(), OLD);
        fs::write(login.join("auth.json"), NEW).unwrap();
        fs::create_dir(main.join(".auth.json.codex-account-hub.tmp")).unwrap();
        assert!(
            complete_reauthorization(
                &fixture.0,
                main.to_str().unwrap(),
                &login,
                &a.id,
                None,
                Some(OLD)
            )
            .is_err()
        );
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), OLD);
        assert_eq!(load_saved_auth(&fixture.0, &a.id).unwrap(), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn restores_missing_corrupt_and_same_identity_active_credentials() {
        let fixture = Fixture::new();
        let source = fixture.home("source", NEW);
        let a = import_current(&fixture.0, source.to_str().unwrap(), None, None).unwrap();
        let missing = fixture.0.join("missing-parent");
        save_current_before_switch(&fixture.0, missing.to_str().unwrap(), &a.id).unwrap();
        activate_account(&fixture.0, &a.id, missing.to_str().unwrap()).unwrap();
        assert_eq!(fs::read(missing.join("auth.json")).unwrap(), NEW);
        for (name, auth) in [("corrupt", b"not-json".as_slice()), ("same-account", OLD)] {
            let main = fixture.home(name, auth);
            save_current_before_switch(&fixture.0, main.to_str().unwrap(), &a.id).unwrap();
            activate_account(&fixture.0, &a.id, main.to_str().unwrap()).unwrap();
            assert_eq!(fs::read(main.join("auth.json")).unwrap(), NEW);
            assert_eq!(load_saved_auth(&fixture.0, &a.id).unwrap(), NEW);
        }
        let backups = fs::read_dir(fixture.0.join("switch-backups")).unwrap();
        assert!(
            backups
                .filter_map(Result::ok)
                .any(|entry| unprotect(&fs::read(entry.path()).unwrap()).unwrap() == b"not-json")
        );
    }

    #[cfg(windows)]
    #[test]
    fn refuses_unreadable_main_auth_and_mismatched_vault_credentials() {
        let fixture = Fixture::new();
        let source = fixture.home("source", NEW);
        let a = import_current(&fixture.0, source.to_str().unwrap(), None, None).unwrap();
        let main = fixture.0.join("main");
        fs::create_dir_all(main.join("auth.json")).unwrap();
        assert!(save_current_before_switch(&fixture.0, main.to_str().unwrap(), &a.id).is_err());
        fs::write(
            fixture.0.join("vault").join(format!("{}.dpapi", a.id)),
            protect(OTHER).unwrap(),
        )
        .unwrap();
        assert!(activate_account(&fixture.0, &a.id, source.to_str().unwrap()).is_err());
        assert_eq!(fs::read(source.join("auth.json")).unwrap(), NEW);
    }

    #[test]
    fn rejects_auth_without_access_token() {
        assert!(validate_auth(br#"{"tokens":{}}"#).is_err());
    }

    #[test]
    fn identity_is_stable_for_same_account() {
        let a = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"one","account_id":"account-1"}}"#;
        let b = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"two","account_id":"account-1"}}"#;
        assert_eq!(auth_identity(a).unwrap(), auth_identity(b).unwrap());
    }

    #[test]
    fn rejects_account_ids_that_could_escape_the_vault() {
        assert!(validate_account_id("../auth").is_err());
        assert!(validate_account_id("aaaaaaaaaaaaaaaaaaaaaaaa").is_ok());
    }

    #[test]
    fn keeps_only_the_newest_switch_backups() {
        let test_dir = std::env::temp_dir().join(format!(
            "codex-account-hub-backup-test-{}-{}",
            std::process::id(),
            now_seconds()
        ));
        let backup_dir = test_dir.join("switch-backups");
        fs::create_dir_all(&backup_dir).unwrap();
        for number in 0..7 {
            fs::write(
                backup_dir.join(format!("{number:02}-account.dpapi")),
                b"test",
            )
            .unwrap();
        }
        fs::write(backup_dir.join("ignore.txt"), b"test").unwrap();
        prune_switch_backups(&test_dir, 5).unwrap();
        let dpapi_count = fs::read_dir(&backup_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|value| value == "dpapi")
            })
            .count();
        assert_eq!(dpapi_count, 5);
        assert!(backup_dir.join("ignore.txt").exists());
        fs::remove_dir_all(&test_dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn verified_switch_with_locked_journal_is_committed_and_recovery_does_not_resave() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = Fixture::new();
        let home = f.home("main", OLD);
        let row = store_auth(&f.0, OTHER, None, None, false).unwrap();
        let saved_path = encrypted_path(&f.0, &row.id).unwrap();
        let before = fs::read(&saved_path).unwrap();
        let mut lock = None;
        let pending = replace_current_auth_verified(
            &f.0,
            home.to_str().unwrap(),
            OTHER,
            &row.id,
            false,
            |path| {
                assert_eq!(fs::read(path).unwrap(), OTHER);
                lock = Some(
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
                        .open(f.0.join("switch-transaction.dpapi"))
                        .unwrap(),
                );
                Ok(())
            },
        )
        .unwrap();
        assert!(pending && recovery::has_journal(&f.0).unwrap());
        drop(lock);
        let report = recovery::run(&f.0, Ok(home.to_str().unwrap().into()));
        assert!(report.restart_suggested && !report.needs_attention);
        assert_eq!(fs::read(home.join("auth.json")).unwrap(), OTHER);
        assert_eq!(fs::read(saved_path).unwrap(), before);
        assert!(!recovery::has_journal(&f.0).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn interrupted_deletion_restores_only_the_verified_indexed_copy_once() {
        for migrated in [false, true] {
            let f = Fixture::new();
            let home = f.home("main", OTHER);
            let row = store_auth(&f.0, OLD, None, None, false).unwrap();
            let path = encrypted_path(&f.0, &row.id).unwrap();
            let bytes = fs::read(&path).unwrap();
            let mut index = read_index(&f.0).unwrap();
            if migrated {
                index.accounts[0].vault_key = identity::legacy_key(OLD);
                write_index(&f.0, &index).unwrap();
            }
            let storage = index.accounts[0].storage_id();
            let staged = staged_path(&f.0, storage).unwrap();
            fs::rename(path, &staged).unwrap();
            let run = || recovery::run(&f.0, Ok(home.to_str().unwrap().into()));
            let report = run();
            assert!(!report.needs_attention && report.messages.len() == 1);
            assert!(!staged.exists());
            assert_eq!(load_saved_auth(&f.0, &row.id).unwrap(), OLD);
            assert!(run().messages.is_empty());
            assert_eq!(
                fs::read(encrypted_path(&f.0, storage).unwrap()).unwrap(),
                bytes
            );
            assert_eq!(fs::read(home.join("auth.json")).unwrap(), OTHER);
        }
    }

    #[cfg(windows)]
    #[test]
    fn vault_anomalies_preserve_all_copies_and_leave_unrelated_accounts_usable() {
        for case in [
            "normal", "orphan", "deleted", "missing", "conflict", "wrong", "damaged", "linked",
        ] {
            let f = Fixture::new();
            let home = f.0.join("empty");
            let good = store_auth(&f.0, OTHER, None, None, false).unwrap();
            let row = store_auth(&f.0, OLD, None, None, false).unwrap();
            let path = encrypted_path(&f.0, &row.id).unwrap();
            let staged = staged_path(&f.0, &row.id).unwrap();
            if matches!(case, "orphan" | "deleted") {
                let mut index = read_index(&f.0).unwrap();
                index.accounts.pop();
                write_index(&f.0, &index).unwrap();
            }
            match case {
                "linked" => {
                    fs::rename(&path, &staged).unwrap();
                    fs::hard_link(&staged, f.0.join("other-copy")).unwrap();
                }
                "deleted" => fs::rename(&path, &staged).unwrap(),
                "missing" => fs::remove_file(&path).unwrap(),
                "conflict" => fs::write(&staged, protect(NEW).unwrap()).unwrap(),
                "wrong" | "damaged" => {
                    fs::remove_file(&path).unwrap();
                    fs::write(
                        &staged,
                        if case == "wrong" {
                            protect(OTHER).unwrap()
                        } else {
                            vec![1]
                        },
                    )
                    .unwrap();
                }
                _ => {}
            }
            let files = || {
                (
                    fs::read(&path).ok(),
                    fs::read(&staged).ok(),
                    fs::read(index_path(&f.0)).unwrap(),
                )
            };
            let before = files();
            for _ in 0..2 {
                let report = recovery::run(&f.0, Ok(home.to_str().unwrap().into()));
                assert_eq!(report.needs_attention, case != "normal", "{case}");
                assert_eq!(report.vault_only, case != "normal");
                assert_eq!(load_saved_auth(&f.0, &good.id).unwrap(), OTHER);
                if case != "normal" {
                    assert!(store_auth(&f.0, NEW, None, None, false).is_err());
                    assert!(delete_account(&f.0, &row.id, None).is_err());
                    assert!(verify_saved_target(&f.0, &row.id).is_err());
                }
                assert_eq!(files(), before);
                assert!(!home.join("auth.json").exists());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn renames_and_safely_deletes_saved_accounts() {
        let test_dir = std::env::temp_dir().join(format!(
            "codex-account-hub-account-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let id = auth_identity(OLD).unwrap();
        let account_id = id.as_str();
        let other_id = "bbbbbbbbbbbbbbbbbbbbbbbb";
        let account = SavedAccount {
            id: account_id.to_string(),
            vault_key: None,
            identity_pending: false,
            vault_issue: None,
            label: "旧名称".to_string(),
            email: None,
            plan_type: None,
            imported_at: now_seconds(),
            is_active: false,
        };
        write_index(
            &test_dir,
            &AccountIndex {
                version: INDEX_VERSION,
                accounts: vec![account],
            },
        )
        .unwrap();
        fs::create_dir_all(test_dir.join("vault")).unwrap();
        fs::write(
            test_dir.join("vault").join(format!("{account_id}.dpapi")),
            protect(OLD).unwrap(),
        )
        .unwrap();

        assert_eq!(
            rename_account(&test_dir, account_id, "新名称")
                .unwrap()
                .label,
            "新名称"
        );
        assert!(delete_account(&test_dir, account_id, Some(account_id)).is_err());
        assert_eq!(list_accounts(&test_dir).unwrap().len(), 1);
        delete_account(&test_dir, account_id, Some(other_id)).unwrap();
        assert!(list_accounts(&test_dir).unwrap().is_empty());
        assert!(
            !test_dir
                .join("vault")
                .join(format!("{account_id}.dpapi"))
                .exists()
        );
        fs::remove_dir_all(&test_dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn atomically_replaces_auth_file() {
        let test_dir = std::env::temp_dir().join(format!(
            "codex-account-hub-replace-test-{}-{}",
            std::process::id(),
            now_seconds()
        ));
        fs::create_dir_all(&test_dir).unwrap();
        let auth_path = test_dir.join("auth.json");
        fs::write(&auth_path, b"old-auth").unwrap();
        replace_auth_file(&auth_path, b"new-auth").unwrap();
        assert_eq!(fs::read(&auth_path).unwrap(), b"new-auth");
        fs::remove_dir_all(&test_dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_output_does_not_contain_plaintext() {
        let secret = b"fixture-refresh-token-never-real";
        let encrypted = protect(secret).unwrap();
        assert!(
            !encrypted
                .windows(secret.len())
                .any(|window| window == secret)
        );
        assert_eq!(unprotect(&encrypted).unwrap(), secret);
    }

    #[cfg(windows)]
    #[test]
    fn migrates_v1_in_place_and_keeps_ambiguous_or_unreadable_rows_locked() {
        let f = Fixture::new();
        let main = f.home("main", OLD);
        let legacy = identity::legacy_key(OLD).unwrap();
        let key = auth_identity(OLD).unwrap();
        let old_path = encrypted_path(&f.0, &legacy).unwrap();
        let encrypted = protect(OLD).unwrap();
        atomic_write(&old_path, &encrypted).unwrap();
        let unknown = "abcdef123456abcdef123456";
        let index = serde_json::json!({"version":1,"accounts":[
            {"id":legacy,"label":"账号 A","email":null,"planType":"plus","importedAt":20},
            {"id":unknown,"label":"待核验","email":null,"planType":null,"importedAt":30}
        ]});
        fs::write(index_path(&f.0), index.to_string()).unwrap();
        assert!(migrate(&f.0).unwrap().is_some());
        assert!(migrate(&f.0).unwrap().is_none());
        let rows = list_accounts(&f.0).unwrap();
        assert_eq!(rows[0].id, key);
        assert_eq!(rows[0].storage_id(), legacy);
        assert_eq!(fs::read(&old_path).unwrap(), encrypted);
        assert_eq!(load_saved_auth(&f.0, &key).unwrap(), OLD);
        assert!(rows[1].identity_pending);
        assert!(delete_account(&f.0, unknown, Some(&key)).is_err());
        assert!(prepare_isolated_home(&f.0, unknown).is_err());
        assert!(activate_account(&f.0, unknown, main.to_str().unwrap()).is_err());
        let isolated = prepare_isolated_home(&f.0, &key).unwrap();
        fs::write(isolated.join("auth.json"), NEW).unwrap();
        let report = recovery::run(&f.0, Ok(main.to_str().unwrap().into()));
        assert!(!report.needs_attention);
        assert_eq!(load_saved_auth(&f.0, &key).unwrap(), NEW);
        assert!(!isolated.join("auth.json").exists());
        let login = f.home("login", NEW);
        let outcome =
            complete_reauthorization(&f.0, main.to_str().unwrap(), &login, &key, None, Some(OLD))
                .unwrap();
        assert!(outcome.current_auth_updated);
        assert_eq!(outcome.account.label, "账号 A");
        assert!(!encrypted_path(&f.0, &key).unwrap().exists());
    }

    #[cfg(windows)]
    #[test]
    fn rechecks_pending_legacy_credentials_after_transient_failure() {
        let f = Fixture::new();
        let legacy = identity::legacy_key(OLD).unwrap();
        let index = serde_json::json!({"version":1,"accounts":[
            {"id":legacy,"label":"旧账号","importedAt":20}
        ]});
        fs::write(index_path(&f.0), index.to_string()).unwrap();
        migrate(&f.0).unwrap();
        assert!(list_accounts(&f.0).unwrap()[0].identity_pending);
        atomic_write(
            &encrypted_path(&f.0, &legacy).unwrap(),
            &protect(OLD).unwrap(),
        )
        .unwrap();
        assert!(migrate(&f.0).unwrap().is_some());
        let key = auth_identity(OLD).unwrap();
        verify_saved_target(&f.0, &key).unwrap();
        assert!(!f.0.join("runtime").join(legacy).join("auth.json").exists());
        assert!(migrate(&f.0).unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn changed_current_login_blocks_reauthorization_and_isolation_respects_store() {
        let f = Fixture::new();
        let main = f.home("main", OLD);
        let home = main.to_str().unwrap();
        let row = import_current(&f.0, home, None, None).unwrap();
        let login = f.home("login", NEW);
        fs::write(main.join("auth.json"), NEW).unwrap();
        assert!(complete_reauthorization(&f.0, home, &login, &row.id, None, Some(OLD)).is_err());
        assert_eq!(load_saved_auth(&f.0, &row.id).unwrap(), OLD);
        assert_eq!(read_optional_auth(home).unwrap().unwrap(), NEW);
        let isolated = row.runtime_home(&f.0);
        fs::create_dir_all(&isolated).unwrap();
        fs::write(
            isolated.join("config.toml"),
            "cli_auth_credentials_store='keyring'",
        )
        .unwrap();
        assert!(prepare_isolated_home(&f.0, &row.id).is_err());
        assert!(!isolated.join("auth.json").exists());
    }

    #[cfg(windows)]
    #[test]
    fn duplicate_addition_cannot_replace_current_or_existing_authorization() {
        let f = Fixture::new();
        let main = f.home("main", OLD);
        let home = main.to_str().unwrap();
        let a = auth_identity(NEW).unwrap();
        assert!(ensure_new_login(&f.0, home, &a).is_err());
        import_current(&f.0, home, None, None).unwrap();
        assert!(
            ensure_new_login(&f.0, home, &a)
                .unwrap_err()
                .contains("重新授权")
        );
        let other = f.home("other", OTHER);
        let b = import_current(&f.0, other.to_str().unwrap(), None, None).unwrap();
        assert!(ensure_new_login(&f.0, home, &b.id).is_err());
        let login = f.home("login", NEW);
        complete_reauthorization(&f.0, home, &login, &a, None, Some(OLD)).unwrap();
        checked_switch(&f.0, &b.id, home, Some(NEW.to_vec())).unwrap();
        checked_switch(&f.0, &a, home, Some(OTHER.to_vec())).unwrap();
        assert_eq!(read_optional_auth(home).unwrap().unwrap(), NEW);
    }

    #[cfg(windows)]
    #[test]
    fn external_write_during_verification_is_not_rolled_back_or_deleted() {
        let f = Fixture::new();
        for existing in [true, false] {
            let main = f.home(if existing { "exists" } else { "empty" }, OLD);
            if !existing {
                fs::remove_file(main.join("auth.json")).unwrap();
            }
            let error = replace_current_auth_verified(
                &f.0,
                main.to_str().unwrap(),
                NEW,
                &auth_identity(NEW).unwrap(),
                false,
                |path| {
                    fs::write(path, OTHER).unwrap();
                    Err("changed".into())
                },
            )
            .unwrap_err();
            assert!(error.contains("未强行回滚"));
            assert_eq!(fs::read(main.join("auth.json")).unwrap(), OTHER);
            recovery::ensure_no_pending(&f.0).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn switch_aborts_on_changed_session_and_refuses_unknown_documents() {
        let f = Fixture::new();
        let main = f.home("main", NEW);
        let home = main.to_str().unwrap();
        let target = f.home("target", OTHER);
        let row = import_current(&f.0, target.to_str().unwrap(), None, None).unwrap();
        assert!(checked_switch(&f.0, &row.id, home, Some(OLD.to_vec())).is_err());
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), NEW);
        let unknown = br#"{"auth_mode":"future","credentials":{}}"#;
        fs::write(main.join("auth.json"), unknown).unwrap();
        assert!(checked_switch(&f.0, &row.id, home, Some(unknown.to_vec())).is_err());
        assert_eq!(fs::read(main.join("auth.json")).unwrap(), unknown);
    }

    #[cfg(windows)]
    #[test]
    fn isolated_query_cannot_overwrite_a_new_login_of_the_same_user() {
        let f = Fixture::new();
        let first = identity::fixture("user", "team", "one");
        let next = identity::fixture("user", "team", "two");
        let main = f.home("main", &first);
        let a = import_current(&f.0, main.to_str().unwrap(), None, None).unwrap();
        let isolated = prepare_isolated_home(&f.0, &a.id).unwrap();
        fs::write(isolated.join("auth.json"), &next).unwrap();
        assert!(finish_isolated_home(&f.0, &a.id, &isolated).is_err());
        assert_eq!(load_saved_auth(&f.0, &a.id).unwrap(), first);
    }
}
