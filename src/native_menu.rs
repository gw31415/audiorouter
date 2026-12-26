//! AppKit menus for the resident status item and foreground dashboard.
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSString, ns_string};
use serde_json::{Value, json};
use std::{cell::RefCell, time::Duration};

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn modified(s: &Value) -> bool {
    s["override"] == true || list(&s["form"]).iter().any(|f| f["source"] == "live")
}
pub fn title(status: &Value) -> String {
    if status["ok"] != true {
        return "AudioRouter — 未接続".into();
    }
    let d = &status["data"];
    let s = &d["snapshot"];
    let name = s["scene"]
        .as_str()
        .or_else(|| {
            list(&s["presets"])
                .iter()
                .find(|p| p["id"] == s["preset"])
                .and_then(|p| p["label"].as_str())
        })
        .or_else(|| s["preset"].as_str())
        .unwrap_or(if s["override"] == true {
            "手動"
        } else {
            "未選択"
        });
    let mut parts = vec!["AudioRouter"];
    if s["selection"] == json!({}) {
        parts.push("自動")
    }
    parts.push(name);
    if modified(s) || d["has_draft"] == true {
        parts.push("変更中")
    }
    if d["panic"] == true {
        parts.push("緊急停止中")
    } else if d["paused"] == true {
        parts.push("オフ")
    } else if d["muted"] == true {
        parts.push("ミュート中")
    } else if d["error"].is_string() {
        parts.push("接続エラー")
    } else if d["runtime"]["state"] != "running" {
        parts.push("待機中")
    }
    parts.join("  ·  ")
}
struct Handler {
    status_item: Option<Retained<NSStatusItem>>,
    standard: RefCell<Vec<objc2::runtime::Sel>>,
    send: Box<dyn Fn(Option<Value>)>,
}
define_class!(
 // SAFETY: objects are main-thread only. AppKit sends the configured
 // selectors from NSButton and NSMenuItem respectively.
 #[unsafe(super=NSObject)]
 #[thread_kind=MainThreadOnly]
 #[ivars=Handler]
 struct AudioRouterMenuTarget;
 unsafe impl NSObjectProtocol for AudioRouterMenuTarget {}
 impl AudioRouterMenuTarget {
    #[unsafe(method(arMenu:))]
    fn open(&self,button:&NSButton){
        let Some(item)=&self.ivars().status_item else{return};
        if item.menu(self.mtm()).is_some(){return}
        let event=NSApplication::sharedApplication(self.mtm()).currentEvent();
        let secondary=event.is_some_and(|e|e.r#type()==NSEventType::RightMouseUp||e.modifierFlags().contains(NSEventModifierFlags::Control));
        if !secondary{(self.ivars().send)(None);return}
        // Only query on demand. A stalled HAL or service must not block the
        // menu indefinitely. Never reuse a stale control snapshot.
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        let _=std::thread::Builder::new().name("menu-status".into()).spawn(move||{
            if let Ok(status)=crate::request("status",json!({})){let _=tx.send(status);}
        });
        let status=rx.recv_timeout(Duration::from_millis(150)).unwrap_or_default();
        let menu=self.build(&status);
        // Let AppKit place the menu below the status bar on its own screen.
        // Restore the button action after tracking so left-click opens the dashboard.
        item.setMenu(Some(&menu));
        // SAFETY: nil sender is permitted. The status item owns the button
        // and its attached menu handles the simulated click.
        unsafe { button.performClick(None); }
        item.setMenu(None);
    }
    #[unsafe(method(arStandard:))]
    fn standard(&self,sender:&NSMenuItem){
        let selector=self.ivars().standard.borrow().get(sender.tag() as usize).copied();
        if let Some(selector)=selector {
            // SAFETY: the table contains only standard one-sender AppKit actions.
            // Resolve the first responder at invocation, never during validation.
            unsafe {NSApplication::sharedApplication(self.mtm()).sendAction_to_from(selector,None,Some(sender));}
        }
    }
    #[unsafe(method(arChoose:))]
    fn choose(&self,sender:&NSMenuItem){
        let payload=sender.representedObject().and_then(|v|v.downcast::<NSString>().ok())
            .and_then(|v|serde_json::from_str::<Value>(&v.to_string()).ok());
        (self.ivars().send)(payload.filter(|p|!p.is_null()));
    }
 }
);
impl AudioRouterMenuTarget {
    fn add(
        &self,
        menu: &NSMenu,
        label: &str,
        action: Value,
        enabled: bool,
    ) -> Retained<NSMenuItem> {
        // SAFETY: action has the NSMenuItem sender signature and this target
        // is retained for the button's full lifetime. NSString is immutable.
        unsafe {
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(label),
                Some(sel!(arChoose:)),
                ns_string!(""),
            );
            item.setTarget(Some(self));
            item.setRepresentedObject(Some(&NSString::from_str(&action.to_string())));
            item.setEnabled(enabled);
            item
        }
    }
    fn fill_presets(&self, presets: &NSMenu, status: &Value) {
        let s = &status["data"]["snapshot"];
        let connected = status["ok"] == true;
        let cmd = |key: &str| action(status, key);
        let off = status["data"]["paused"] == true;
        self.add(presets, "オフ", cmd("off"), connected && !off)
            .setState(i64::from(off) as _);
        if off && (s["override"] == true || status["data"]["has_draft"] == true) {
            self.add(presets, "現在の配線", cmd("resume-wiring"), connected);
        }
        let automatic = !off && s["selection"] == json!({}) && s["override"] != true;
        self.add(presets, "自動", cmd("auto"), connected && !automatic)
            .setState(i64::from(automatic) as _);
        let startup = NSMenu::new(self.mtm());
        startup.setAutoenablesItems(false);
        let mut auto = cmd("set-startup");
        auto["mode"] = json!("auto");
        let checked = s["startup"] == json!({});
        self.add(&startup, "自動", auto, connected && !checked)
            .setState(i64::from(checked) as _);
        let manage = NSMenu::new(self.mtm());
        manage.setAutoenablesItems(false);
        let mut choices = Vec::new();
        for (key, items) in [("scene", "scenes"), ("preset", "presets")] {
            for entry in list(&s[items]) {
                let Some(id) = entry["id"].as_str() else {
                    continue;
                };
                let referenced =
                    key == "preset" && list(&s["scenes"]).iter().any(|r| r["preset"] == id);
                if referenced
                    && s["selection"]["preset"] != id
                    && s["startup"]["preset"] != id
                    && !(s["scene"].is_null() && s["preset"] == id)
                {
                    continue;
                }
                choices.push((
                    key,
                    id,
                    entry["label"].as_str().unwrap_or(id),
                    entry,
                    referenced,
                ));
            }
        }
        for &(key, id, name, entry, referenced) in &choices {
            let label = if matches!(name, "自動" | "オフ" | "現在の配線")
                || choices.iter().filter(|item| item.2 == name).count() > 1
            {
                if key == "scene" {
                    format!("{name} · 保存版（{id}）")
                } else {
                    format!("{name} · 定義（{id}）")
                }
            } else {
                name.to_owned()
            };
            let enabled = connected && entry["available"] != false && entry["enabled"] != false;
            let selected = !off && s["override"] != true && s["selection"][key] == id;
            let start = s["startup"][key] == id;
            let make = |op: &str| {
                let mut value = cmd(op);
                value["id"] = json!(id);
                value["mode"] = json!(key);
                value
            };
            self.add(presets, &label, make(key), enabled && !selected)
                .setState(i64::from(selected) as _);
            self.add(&startup, &label, make("set-startup"), enabled && !start)
                .setState(i64::from(start) as _);
            let protected = s[key] == id || start || referenced;
            if !protected || !enabled {
                let detail = submenu(&manage, &label);
                if !enabled {
                    self.add(
                        &detail,
                        entry["reason"].as_str().unwrap_or("使用不可"),
                        Value::Null,
                        false,
                    );
                }
                if !protected {
                    if key == "scene" {
                        self.add(&detail, "名前を変更…", make("rename"), true);
                    }
                    self.add(&detail, "プリセットを削除…", make("delete"), true);
                }
            }
        }
        separator(presets);
        self.add(presets, "起動時", Value::Null, connected)
            .setSubmenu(Some(&startup));
        if manage.numberOfItems() > 0 {
            self.add(presets, "プリセットを管理", Value::Null, true)
                .setSubmenu(Some(&manage));
        }
        if !(s["override"] == true && list(&s["processors"]).is_empty())
            && list(&s["form"]).iter().any(|f| {
                f["visible"] != false
                    && !list(&s["processors"]).iter().any(|p| {
                        p["bindings"]
                            .as_object()
                            .is_some_and(|b| b.values().any(|v| *v == f["id"]))
                    })
            })
        {
            self.add(presets, "現在のプリセットを調整…", cmd("fields"), true);
        }
    }
    fn build(&self, status: &Value) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        menu.setAutoenablesItems(false);
        let d = &status["data"];
        let s = &d["snapshot"];
        let connected = status["ok"] == true;
        let cmd = |key: &str| action(status, key);
        let sep = || menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        self.add(&menu, &title(status), Value::Null, false);
        self.add(&menu, "ダッシュボードを開く", Value::Null, true);
        sep();
        let presets = NSMenu::new(self.mtm());
        presets.setAutoenablesItems(false);
        self.add(&menu, "プリセット", Value::Null, connected)
            .setSubmenu(Some(&presets));
        self.fill_presets(&presets, status);
        if modified(s) && s["scene"].is_string() {
            self.add(&menu, "上書き保存…", cmd("overwrite"), true);
        }
        self.add(
            &menu,
            "別名で保存…",
            cmd("save"),
            connected && (s["preset"].is_string() || !list(&d["graph"]["routes"]).is_empty()),
        );
        if modified(s) {
            self.add(&menu, "一時的な変更を取り消す…", cmd("reset"), true);
        }
        sep();
        for (label, key) in [
            ("デバイスを追加…", "virtuals"),
            ("設定…", "settings"),
            ("診断とログ…", "bottom"),
            ("設定を再読み込み…", "reload"),
        ] {
            self.add(&menu, label, cmd(key), connected);
        }
        sep();
        if d["panic"] == true {
            self.add(&menu, "緊急停止を解除…", cmd("clear"), true);
        } else if d["muted"] == true {
            self.add(&menu, "ミュートを解除…", cmd("unmute"), true);
        }
        self.add(&menu, "AudioRouter を終了", cmd("quit"), true);
        menu
    }
}
thread_local! {static TARGET:RefCell<Option<Retained<AudioRouterMenuTarget>>>=const{RefCell::new(None)};}
fn action(status: &Value, key: &str) -> Value {
    json!({"action":key,"revision":status["revision"],"generation":status["data"]["snapshot"]["selection_generation"]})
}
fn target(
    mtm: objc2::MainThreadMarker,
    status_item: Option<Retained<NSStatusItem>>,
    send: impl Fn(Option<Value>) + 'static,
) -> Retained<AudioRouterMenuTarget> {
    let alloc = AudioRouterMenuTarget::alloc(mtm).set_ivars(Handler {
        status_item,
        standard: RefCell::default(),
        send: Box::new(send),
    });
    // SAFETY: NSObject's designated initializer, after initializing Rust ivars.
    let target: Retained<AudioRouterMenuTarget> = unsafe { msg_send![super(alloc), init] };
    TARGET.with(|slot| *slot.borrow_mut() = Some(target.clone()));
    target
}
pub fn bind(
    item: &Retained<NSStatusItem>,
    button: &NSButton,
    send: impl Fn(Option<Value>) + 'static,
) {
    let target = target(button.mtm(), Some(item.clone()), send);
    // SAFETY: action takes an NSButton. TARGET outlives the menu bar item.
    unsafe {
        button.setTarget(Some(&target));
        button.setAction(Some(sel!(arMenu:)));
        let _: () = msg_send![button,setAccessibilityLabel:ns_string!("AudioRouter")];
    }
    button.setToolTip(Some(ns_string!("クリックで開く・右クリックでメニュー")));
    button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
}

fn submenu(parent: &NSMenu, name: &str) -> Retained<NSMenu> {
    let title = NSString::from_str(name);
    let menu = NSMenu::new(parent.mtm());
    menu.setTitle(&title);
    menu.setAutoenablesItems(false);
    // SAFETY: no action is associated with a submenu heading.
    let item =
        unsafe { parent.addItemWithTitle_action_keyEquivalent(&title, None, ns_string!("")) };
    item.setSubmenu(Some(&menu));
    menu
}
fn standard(
    menu: &NSMenu,
    title: &str,
    selector: objc2::runtime::Sel,
    key: &str,
) -> Retained<NSMenuItem> {
    let target = TARGET.with(|t| t.borrow().clone().expect("menu target installed"));
    let mut table = target.ivars().standard.borrow_mut();
    let index = table
        .iter()
        .position(|s| *s == selector)
        .unwrap_or_else(|| {
            table.push(selector);
            table.len() - 1
        });
    drop(table);
    // SAFETY: the main-thread target is retained for the menu lifetime.
    unsafe {
        let item = menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            Some(sel!(arStandard:)),
            &NSString::from_str(key),
        );
        item.setTag(index as isize);
        item.setTarget(Some(&target));
        item
    }
}
fn separator(menu: &NSMenu) {
    menu.addItem(&NSMenuItem::separatorItem(menu.mtm()));
}
struct DynamicMenus {
    file: Retained<NSMenu>,
    presets: Retained<NSMenu>,
    audio: Retained<NSMenu>,
}
thread_local! {static MENUS:RefCell<Option<DynamicMenus>>=const{RefCell::new(None)};}

/// Install once, after GPUI has finished launching. Never replace the Window
/// menu on status refresh: AppKit owns its list of live document windows.
pub fn install(send: impl Fn(Option<Value>) + 'static) {
    let mtm = objc2::MainThreadMarker::new().expect("AppKit main thread");
    let app = NSApplication::sharedApplication(mtm);
    let target = target(mtm, None, send);
    let bar = NSMenu::new(mtm);
    // GPUI validates commands under a non-reentrant lock. AppKit can
    // validate nested menus while inspecting the bar, so manage state explicitly.
    bar.setAutoenablesItems(false);
    let app_menu = submenu(&bar, "AudioRouter");
    standard(
        &app_menu,
        "AudioRouter について",
        sel!(orderFrontStandardAboutPanel:),
        "",
    );
    separator(&app_menu);
    target
        .add(&app_menu, "設定…", json!({"action":"settings"}), true)
        .setKeyEquivalent(ns_string!(","));
    separator(&app_menu);
    standard(&app_menu, "AudioRouter を隠す", sel!(hide:), "h");
    standard(&app_menu, "ほかを隠す", sel!(hideOtherApplications:), "h")
        .setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    standard(&app_menu, "すべてを表示", sel!(unhideAllApplications:), "");
    separator(&app_menu);
    target
        .add(
            &app_menu,
            "AudioRouter を終了",
            json!({"action":"quit"}),
            true,
        )
        .setKeyEquivalent(ns_string!("q"));
    let file = submenu(&bar, "ファイル");
    let edit = submenu(&bar, "編集");
    standard(&edit, "取り消す", sel!(undo:), "z");
    standard(&edit, "やり直す", sel!(redo:), "Z");
    separator(&edit);
    standard(&edit, "カット", sel!(cut:), "x");
    standard(&edit, "コピー", sel!(copy:), "c");
    standard(&edit, "ペースト", sel!(paste:), "v");
    standard(&edit, "すべてを選択", sel!(selectAll:), "a");
    let presets = submenu(&bar, "プリセット");
    let audio = submenu(&bar, "オーディオ");
    let windows = submenu(&bar, "ウインドウ");
    standard(&windows, "しまう", sel!(performMiniaturize:), "m");
    standard(&windows, "拡大／縮小", sel!(performZoom:), "");
    separator(&windows);
    target.add(
        &windows,
        "ダッシュボードを表示",
        json!({"action":"dashboard"}),
        true,
    );
    target.add(&windows, "診断とログ…", json!({"action":"bottom"}), true);
    separator(&windows);
    standard(&windows, "すべてを手前に移動", sel!(arrangeInFront:), "");
    app.setMainMenu(Some(&bar));
    app.setWindowsMenu(Some(&windows));
    MENUS.with(|m| {
        *m.borrow_mut() = Some(DynamicMenus {
            file,
            presets,
            audio,
        })
    });
    refresh(&Value::Null, &Value::Null);
}
pub fn refresh(status: &Value, _inventory: &Value) {
    TARGET.with(|slot| {
        MENUS.with(|menus| {
            let Some(t) = slot.borrow().clone() else {
                return;
            };
            let menus = menus.borrow();
            let Some(DynamicMenus {
                file,
                presets,
                audio,
            }) = menus.as_ref()
            else {
                return;
            };
            for m in [file, presets, audio] {
                m.removeAllItems();
            }
            let cmd = |key: &str| action(status, key);
            let d = &status["data"];
            let s = &d["snapshot"];
            let ok = status["ok"] == true;
            standard(file, "ウインドウを閉じる", sel!(performClose:), "w");
            separator(file);
            t.add(
                file,
                "上書き保存…",
                cmd("overwrite"),
                modified(s) && s["scene"].is_string(),
            )
            .setKeyEquivalent(ns_string!("s"));
            t.add(
                file,
                "別名で保存…",
                cmd("save"),
                ok && (s["preset"].is_string() || !list(&d["graph"]["routes"]).is_empty()),
            )
            .setKeyEquivalent(ns_string!("S"));
            t.add(file, "設定を再読み込み…", cmd("reload"), ok);
            t.fill_presets(presets, status);
            if modified(s) {
                separator(presets);
                t.add(presets, "一時的な変更を取り消す…", cmd("reset"), true);
            }
            t.add(audio, &title(status), Value::Null, false);
            t.add(audio, "デバイスを追加…", cmd("virtuals"), ok);
            if d["panic"] == true {
                t.add(audio, "緊急停止を解除…", cmd("clear"), true);
            } else if d["muted"] == true {
                t.add(audio, "ミュートを解除…", cmd("unmute"), true);
            }
        })
    });
}

// GPUI's defer callback still holds a mutable App borrow. AppKit runs a
// nested event loop while tracking menus, including input-source callbacks
// which borrow the App again. Enter tracking only on a new main queue turn.
pub fn popup(status: Value, presets_only: bool) {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let Some(owner) = NSApplication::sharedApplication(mtm).keyWindow() else {
        return;
    };
    let number = owner.windowNumber();
    let NSPoint { x, y } = NSEvent::mouseLocation();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return;
        };
        let Some(window) = NSApplication::sharedApplication(mtm).keyWindow() else {
            return;
        };
        if window.windowNumber() != number || !window.isVisible() || window.isMiniaturized() {
            return;
        }
        let Some(target) = TARGET.with(|t| t.borrow().clone()) else {
            return;
        };
        let menu = if presets_only {
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            target.fill_presets(&menu, &status);
            menu
        } else {
            target.build(&status)
        };
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(x, y), None);
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_reports_status_and_prioritizes_emergency_stop() {
        assert!(title(&Value::Null).contains("未接続"));
        let mut status = json!({"ok":true,"data":{"paused":true,"snapshot":{
            "scene":"Voice","selection":{},"form":[{"source":"live"}]}}});
        let text = title(&status);
        for label in ["自動", "Voice", "変更中", "オフ"] {
            assert!(text.contains(label));
        }
        status["data"]["panic"] = json!(true);
        assert!(title(&status).contains("緊急停止中"));
        assert!(!title(&status).contains("オフ"));
    }
}
