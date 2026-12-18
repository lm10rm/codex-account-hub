//! Only the backend sees the temporary authorization URL. An ordinary browser
//! opened explicitly by the user is never tracked or closed by the hub.
use std::path::Path;

const INVALID_LINK: &str = "登录链接无效，请重新生成链接";

pub fn validate_url(url: &str) -> Result<(), String> {
    // Check the raw authority too. URL parsers can normalize credentials,
    // escapes, backslashes and control characters differently from Windows.
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .map(|(host, _)| host)
        .ok_or(INVALID_LINK)?;
    if !matches!(host, "auth.openai.com" | "chatgpt.com")
        || url.len() > 16_384
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\\'))
        || reqwest::Url::parse(url)
            .map_err(|_| INVALID_LINK)?
            .host_str()
            != Some(host)
    {
        return Err(INVALID_LINK.into());
    }
    Ok(())
}

#[cfg(windows)]
mod profile;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use profile::cleanup;
#[cfg(windows)]
pub use windows::copy;

#[derive(Default)]
pub struct LoginBrowser(#[cfg(windows)] std::sync::Mutex<Option<profile::Window>>);

impl LoginBrowser {
    pub fn open(
        &self,
        data_dir: &Path,
        request_id: &str,
        url: &str,
        browser: &str,
    ) -> Result<(), String> {
        validate_url(url)?;
        #[cfg(windows)]
        {
            if browser == "default" {
                return windows::open_default(url);
            }
            let mut active = self.0.lock().map_err(|_| "独立登录窗口状态不可用")?;
            if let Some(window) = active.as_mut() {
                if !window.exited()? {
                    return Err("独立登录窗口已打开，请在该窗口继续或关闭后重试".into());
                }
                if let Some(closed) = active.take() {
                    closed.finish(false);
                }
            }
            *active = Some(profile::Window::open(data_dir, request_id, url, browser)?);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (data_dir, request_id, browser);
            Err("当前系统不支持打开登录浏览器".into())
        }
    }

    pub fn finish(&self, request_id: &str, auto_close: bool) {
        #[cfg(windows)]
        if let Ok(mut active) = self.0.lock()
            && let Some(window) = active.take_if(|w| w.request_id == request_id)
        {
            window.finish(auto_close);
        }
        #[cfg(not(windows))]
        let _ = (request_id, auto_close);
    }
}

#[cfg(not(windows))]
pub fn cleanup(_: &Path) -> Result<usize, String> {
    Ok(0)
}

#[cfg(not(windows))]
pub fn copy(url: &str) -> Result<(), String> {
    validate_url(url)?;
    Err("当前系统不支持复制登录链接".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_official_https_authorities_are_accepted() {
        assert!(validate_url("https://auth.openai.com/oauth/authorize?state=secret&x=%20").is_ok());
        for url in [
            "http://auth.openai.com/oauth/authorize",
            "https://auth.openai.com.evil.test/",
            "https://auth.openai.com@evil.test/",
            "https://user@auth.openai.com/",
            "https://auth.openai.com:444/",
            "https://auth.openai.com\\@evil.test/",
            "https://auth.openai.com/\0",
            "https://auth.openai.com/\"--other",
            "https://auth.openai.com/\r\n",
            "file:///test",
        ] {
            let message = validate_url(url).unwrap_err();
            assert_eq!(message, INVALID_LINK);
        }
    }

    #[test]
    fn unknown_browser_is_not_a_system_browser_fallback() {
        let data = tempfile::tempdir().unwrap();
        let result = LoginBrowser::default().open(
            data.path(),
            "id",
            "https://auth.openai.com/oauth/authorize",
            "other",
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 0);
    }
}
