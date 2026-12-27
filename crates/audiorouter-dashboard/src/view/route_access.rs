//! All direct controls edit one unambiguous route. Shared preset fields
//! remain editable through the preset form, where their scope is explicit.
use super::*;

pub(super) struct Access {
    pub channels: Option<&'static str>,
    pub remove: Option<&'static str>,
    pub remove_title: &'static str,
    pub mute: Option<&'static str>,
    pub gain: Option<&'static str>,
}

pub(super) fn access(s: &Value, i: usize, draft: bool) -> Access {
    let routes = list(&s["routes"]);
    let route = &s["routes"][i];
    let unique = route["id"].as_str().is_some_and(|id| {
        !id.trim().is_empty() && routes.iter().filter(|r| r["id"] == id).count() == 1
    });
    let ambiguous = (!unique).then_some("接続を一意に識別できません。");
    let channels = if draft {
        Some("先に配線の下書きを適用または破棄してください。")
    } else {
        ambiguous
    };
    let required = routes.len() > 1
        && list(&s["processors"]).iter().any(|p| {
            p["device"].is_string()
                && p["device"] == route["to"]
                && !routes
                    .iter()
                    .enumerate()
                    .any(|(j, r)| j != i && r["to"] == p["device"] && r["manual"] != true)
        });
    let remove = channels.or(required.then_some("この接続はプリセットの音声処理に必要です。"));
    let remove_title = if draft {
        "接続を削除（下書きあり）"
    } else if !unique {
        "接続を削除（対象を識別できません）"
    } else if required {
        "接続を削除（プリセットで必須）"
    } else {
        "接続を削除…"
    };
    let blocked = |key: &str, shared: &'static str| {
        if ambiguous.is_some() {
            return ambiguous;
        }
        let binding = route["bindings"][key].as_str()?;
        if routes
            .iter()
            .any(|r| r["id"] != route["id"] && r["bindings"][key] == binding)
        {
            return Some(shared);
        }
        list(&s["form"])
            .iter()
            .find(|f| f["id"] == binding)
            .is_none_or(|f| f["enabled"] == false || f["locked"] == true)
            .then_some("現在のプリセットでは変更できません。")
    };
    Access {
        channels,
        remove,
        remove_title,
        mute: blocked("mute", "複数の接続で同じミュート設定を使用しています。"),
        gain: blocked("gain_db", "複数の接続で同じゲイン設定を使用しています。"),
    }
}

pub(super) fn manual_warning(data: &Value, remaining: usize) -> &'static str {
    let s = &data["snapshot"];
    if s["preset"].is_string()
        && ((remaining == 0 && !list(&s["processors"]).is_empty())
            || (list(&s["processors"]).is_empty()
                && list(&data["graph"]["virtual_devices"]).is_empty()))
    {
        "\n手動配線に切り替わり、プリセット・シーンとの連動が解除されます。"
    } else {
        ""
    }
}

impl Dashboard {
    pub(super) fn route_access(&self, i: usize) -> Access {
        access(
            self.snapshot(),
            i,
            self.data()["has_draft"] == true
                || (!self.state.draft.is_null() && self.state.draft != self.data()["graph"]),
        )
    }
    pub(super) fn remove_action(&self, i: usize) -> ActionSpec {
        remove_action(self.data(), i, &self.state.devices)
    }
}

pub(super) fn remove_action(data: &Value, i: usize, devices: &Value) -> ActionSpec {
    let g = &data["graph"];
    let s = &data["snapshot"];
    let mut display = describe_route(g, &g["routes"][i], devices);
    let remaining = list(&g["routes"]).len().saturating_sub(1);
    if remaining == 0 {
        display
            .push_str("\n最後の接続を削除すると、AudioRouter の配線を通る音がすべて止まります。");
    }
    display.push_str(manual_warning(data, remaining));
    ask(
        "route.remove",
        json!({"id":s["routes"][i]["id"],"display":display,
        "selection_generation":s["selection_generation"],"inventory_generation":data["inventory_generation"]}),
        "",
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn direct_edits_require_one_target_per_control() {
        let mut s = json!({"routes":[{"id":"a","bindings":{"gain_db":"g"}},{"id":"b","bindings":{"gain_db":"g"}}],"form":[{"id":"g"}]});
        assert!(access(&s, 0, false).gain.is_some());
        assert!(access(&s, 0, false).mute.is_none());
        s["routes"][1]["bindings"] = json!({});
        assert!(access(&s, 0, true).gain.is_none());
        s["routes"][1]["id"] = json!("a");
        let a = access(&s, 1, false);
        assert!(a.channels.is_some() && a.remove.is_some() && a.mute.is_some() && a.gain.is_some());
    }
}
