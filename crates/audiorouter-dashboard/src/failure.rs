// Explicit requests arrive once, independently of render and the native state cache.
// Status polling, in contrast, reports the same incident until it resolves.
use super::*;
pub(crate) fn summary(raw: &str) -> String {
    let raw = raw.trim();
    let line = raw.lines().next().unwrap_or("");
    if line.contains("disk conflict") || line.contains("changed on disk") {
        "設定ファイルが外部で変更されました。現在の変更を別名で保存してから、設定を再読み込みしてください。".into()
    } else if line.contains("inventory_unavailable") {
        "オーディオデバイスを確認できません。接続と設定を確認してください。".into()
    } else if line.contains("policy:")
        || line.contains("[string \"policy\"]")
        || raw.contains("stack traceback:")
    {
        "プリセットを適用できません。設定とデバイスの割り当てを確認してください。".into()
    } else if line.contains("restart AudioRouter") || line.starts_with("unverified") {
        view::group::provider_error(raw)
    } else if line.starts_with("conflict:") || line.contains("stale_") {
        "設定が変更されました。対象を確認してもう一度操作してください。".into()
    } else if line.starts_with("busy:") {
        "デバイスを使用中です。処理が終わってからもう一度操作してください。".into()
    } else if line.chars().any(|c| matches!(c,'ぁ'..='ヿ'|'一'..='鿿')) {
        line.chars().take(300).collect()
    } else {
        "操作を完了できません。診断とログを確認してください。".into()
    }
}

pub(crate) fn report(w: Option<&Window>, raw: &str) {
    if raw.trim().is_empty() {
        return;
    }
    eprintln!("AudioRouter: {raw}");
    #[cfg(target_os = "macos")]
    if !cfg!(test) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use std::ffi::{CString, c_char, c_void};
        unsafe extern "C" {
            fn ARReportFailure(view: *mut c_void, message: *const c_char);
        }
        let view = w
            .and_then(|w| HasWindowHandle::window_handle(w).ok())
            .and_then(|h| match h.as_raw() {
                RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr()),
                _ => None,
            })
            .unwrap_or(std::ptr::null_mut());
        if let Ok(text) = CString::new(summary(raw).replace('\0', " ")) {
            // SAFETY: main-thread borrowed view and message; AppKit copies before returning.
            unsafe { ARReportFailure(view, text.as_ptr()) }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = w;
}

#[derive(Default)]
pub(crate) struct Incidents {
    current: Vec<String>,
    submitted: Option<String>,
}
#[derive(Default)]
pub(crate) struct ConnectionWatch {
    connected: bool,
    missed: u8,
}
impl ConnectionWatch {
    pub(crate) fn poll(&mut self, ok: bool) -> bool {
        if ok {
            self.connected = true;
            self.missed = 0;
            return false;
        }
        self.missed = self.missed.saturating_add(1);
        self.connected && self.missed == 3
    }
}
impl Incidents {
    pub(crate) fn submitted(&mut self, message: &str) {
        self.submitted = Some(summary(message));
    }
    pub(crate) fn changed(&mut self, status: &Value) -> Vec<String> {
        if status["ok"] != true {
            return vec![];
        }
        let d = &status["data"];
        let runtime = d["error"]
            .as_str()
            .or_else(|| d["error"]["message"].as_str())
            .or_else(|| runtime_error(status));
        let mut next = Vec::new();
        let mut fresh = Vec::new();
        let submitted = self.submitted.take();
        for raw in [d["snapshot"]["view_error"].as_str(), runtime]
            .into_iter()
            .flatten()
            .filter(|e| !e.is_empty())
        {
            if raw.contains("inventory_unavailable") && (!next.is_empty() || submitted.is_some()) {
                next.push(raw.into());
                continue;
            }
            if !self.current.iter().chain(&next).any(|v| v == raw)
                && submitted.as_deref() != Some(summary(raw).as_str())
            {
                fresh.push(raw.into());
            }
            next.push(raw.into());
        }
        self.current = next;
        fresh
    }
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn polling_coalesces_derived_failures_and_rearms_after_recovery() {
    let mut incidents = Incidents::default();
    let policy = "音声を開始できません。 runtime error: [string \"policy\"]:190: attempt to get length of a nil value\nstack traceback:...";
    let bad = json!({"ok":true,"data":{"snapshot":{"view_error":policy},"error":"inventory_unavailable"}});
    assert!(summary(policy).contains("プリセット"));
    assert!(incidents.changed(&Value::Null).is_empty());
    assert_eq!(incidents.changed(&bad).len(), 1);
    for _ in 0..30 {
        assert!(incidents.changed(&bad).is_empty());
    }
    assert!(incidents.changed(&json!({"ok":true})).is_empty());
    assert_eq!(incidents.changed(&bad).len(), 1);
    assert!(!summary("policy:190\nstack traceback").contains("stack"));
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn sustained_disconnect_counts_unchanged_polls_once_per_outage() {
    let mut watch = ConnectionWatch::default();
    for _ in 0..10 {
        assert!(!watch.poll(false));
    }
    for _ in 0..2 {
        assert!(!watch.poll(true));
        for i in 1..=10 {
            assert_eq!(watch.poll(false), i == 3);
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn disk_conflict_explains_recovery() {
    assert!(summary("disk conflict").contains("別名で保存"));
    assert!(summary("conflict: file changed on disk").contains("再読み込み"));
}
