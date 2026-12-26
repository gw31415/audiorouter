# Native dashboard

Run `audiorouter dashboard`. The GPUI window connects to the user service over local IPC. Close the window at any time and the routes keep running. For a source build, keep `audiorouter-dashboard` beside `audiorouter`.

On macOS, a daemon running from an [installed AudioRouter app bundle](installation.md#macos-menu-bar-app) in a desktop session adds one menu bar icon. Click the icon to open the dashboard or bring it forward. Secondary-click for quick actions. Closing the main window with the red button or ⌘W removes the dashboard from the Dock and exits the UI process. The menu bar icon and audio service keep running. Use ⌘Q to quit both. Terminal-only, SSH and isolated test launches work without the status icon.

The paths below use the macOS application menus. Use **ファイル** to save presets and **プリセット** to choose one, manage saved versions or change startup behavior. On other platforms, use the dashboard’s **プリセット** picker for preset actions and **•••** for the other commands.

## Connect a headset

1. Choose **サービスを開始** if the service is offline. For an empty configuration, choose **初期設定を作成**, then **設定再読込** and review the changes.
2. Open **プリセット → 現在のプリセットを調整…** or use **現在のプリセットを調整…** on the empty patchbay. The starter preset is already selected. For processed voice on macOS, [install Koe](installation.md#optional-macos-components) and select **通話** if necessary.
3. Choose **入力**. The starter defaults to **未選択** (`input_device = "@none"`). **出力** defaults to **自動** (`output_device = "@auto"`) and shows the matched output when available. You can select a different eligible output. Save with **ファイル → 上書き保存…** or use **別名で保存…** for the first named version.
4. Check the source and destination of each cable before confirming **この接続を許可…**. Approve microphone → Koe to send your voice to the virtual microphone. Approve Koe → headphones separately if you want to hear yourself. Start with your headphone volume low. Select **Koe** as the microphone in your call app.

## Windows and navigation

On macOS, the patchbay uses a frosted glass background. It uses Liquid Glass on macOS 26 or later when available and a standard blur otherwise. Device cards and cables stay sharp. Turn on **System Settings → Accessibility → Display → Reduce transparency** for a solid dark background.

Scroll anywhere on the patchbay to zoom around the pointer, including over device cards, arrows and dB values. Scrolling leaves audio levels unchanged.

Selecting a device or cable opens its own inspector window. Switch directly between cables and devices. Use the window’s close button to dismiss it.

**デバイスを追加…**, **設定** and **診断とログ** each open a separate window. Selecting a command again brings that window forward. Use Escape to go back or close a utility, or **⌘W** on macOS (**Ctrl+W** elsewhere) to close the current window. Closing the dashboard closes its utilities without stopping the service.

## Adjust the sound

Click a cable’s level to toggle mute. Drag its dB value vertically to adjust gain. Shift-click the level or click the arrow to inspect channel mappings. In the inspector, click the dB value to enter an exact gain within the preset’s range and step. **ミュート** is a separate switch.

On macOS, click the **Koe** node to open Koe’s SwiftUI controls inside the dashboard. Drag **Pitch** or **Formant** vertically to hear changes as you move. Double-click a dial to reset it to zero. You can close the panel without stopping processing.

The dashboard verifies and loads the signed `/Applications/Koe.app/Contents/Frameworks/KoeUI.dylib`. Koe.app does not need to be running. If the panel cannot load, install a compatible official build in Applications. The audio service handles routing independently of the panel.

When a preset assigns Koe to AudioRouter, opening Koe.app manually brings this panel forward. The command `audiorouter processor open-ui voice_fx` does the same for the starter voice preset. AudioRouter remains the only resident controller. For standalone use, select a preset without Koe or stop the AudioRouter service, then open Koe.app to use its own menu bar controls.

## Choose and save presets

Open the **プリセット** menu. Both the picker and **起動時** list each saved version. The original preset stays visible if it has no saved versions or is itself selected, running, or set for startup. Select **自動** to follow the configuration’s selection rule. Expand **起動時** to change the next startup selection independently.

- **現在のプリセットを調整** appears when the preset has additional visible fields. Luau controls the order, visibility, available choices and enabled state of each field. A preset can include switches, text, numeric controls and channel mappings alongside device choices. Drag a slider or dial to hear changes, double-click to reset to the declared default, or select its value to type a number. For a matrix, edit the channel assignments and choose **適用**. Adjust Koe on its node.
- Choose **別名で保存…** to keep a named version. With a modified saved version selected, **上書き保存…** updates it. **一時的な変更を取り消す…** discards live parameter changes.
- Inside Koe, **Save** updates only the voice settings of the selected saved preset. **Reload** clears temporary voice adjustments. Save a named preset first if **Save** is unavailable.
- The CLI calls a named set of preset parameters a *scene*. For example, `audiorouter scene apply desk` selects **desk** in this same picker.

For a preset that uses Koe, **別名で保存…** and **上書き保存…** include manual wiring changes together with the preset settings. A manual patch without a processor is saved as a static preset. Saving does not reload files. If reloading would replace your manual wiring, the dashboard warns you before applying the change.

## Edit the patchbay

The diagram groups related inputs and outputs on one device card when the service can verify their physical relationship. Each direction has its own meter. Permissions still refer to exact endpoint pairs.

Click anywhere along a cable or its arrow to inspect that connection. Click a device card to see its connections, or click a port to select its cable. Shared ports open the device’s connection list. Click another cable or device to switch directly, or click the background to clear the selection.

Choose **オーディオ → デバイスを追加…** on macOS or **••• → デバイスを追加…** elsewhere. Under **既存のデバイス**, select an endpoint or enter the name of a disconnected device, then choose **追加**. Drag a green input port to a blue output port. Select a channel mapping and choose **下書きに追加**. Review the draft before applying it. Device changes can invalidate a draft.

Drag a card to move it or the background to pan. Scroll vertically over the diagram to zoom around the pointer. Scrolling over a cable’s dB value also zooms. Drag the value vertically to change gain. Open **AudioRouter → 設定 → 配線図** for the zoom slider. Choose **等倍に戻す** for 100% zoom, **位置を固定** to lock positions or **配置をリセット** to restore the layout.

On macOS, **デバイスを追加… → 仮想デバイスを作成** creates a virtual device. Enter a display name, select 1–16 channels and choose **作成して追加**. Select an existing virtual device and choose **編集…** to change its settings. Renaming preserves the device identity. Disconnect active routes before deleting a device.

## Service controls

- Choose **プリセット → オフ** to stop routing while keeping the service running. The patchbay dims and displays **AudioRouterはオフです**. While it is dimmed, clicking, dragging and scrolling cannot edit or zoom the wiring. Choose **オンにする** in the center to resume with your current wiring and live adjustments, even if the patchbay is empty. With the patchbay focused, press Return or Space to resume. **Reduce motion** skips the fade. When manual wiring or a pending draft exists, **現在の配線** resumes the active wiring and leaves the draft unapplied.
- On macOS, **AudioRouter → AudioRouter を終了** (⌘Q) stops the service and closes the dashboard. You can also secondary-click the menu bar icon and choose **AudioRouter を終了**. Closing the window alone keeps the service running. Reopen the installed app in Finder to start the service again.
- **ウインドウ → 診断とログ** shows diagnostics, pending wiring changes and service logs.
- **AudioRouter → 設定** contains sample rate and buffer size. Changing these can briefly interrupt audio. Choose **バッファサイズ → その他…** to enter a buffer size from 1 to 8192 frames. The value 15 selects **自動**. Choose **自動** to resume automatic negotiation.
- Edit [configuration files](../reference/configuration.md) in your editor. Use `audiorouter config paths --json` to locate them. Choose **ファイル → 設定を再読み込み…** to review and apply file changes.

### Keyboard

| Key | Action |
| --- | --- |
| `P` | Open presets |
| `I` | Open additional preset fields when available |
| `D` | Open **デバイスを追加…** |
| `,` | Open the quick actions menu |
| `+` / `-` / `0` | Zoom in, zoom out or return to 100% |
| ⌘, (macOS) / Ctrl+, | Open Settings |
| Tab / Shift+Tab | Move between controls |
| Escape | Close the current menu or inspector, or cancel an edit |

## Custom layouts

The service evaluates `dashboard.luau`. Inspect the active definition with `audiorouter view get dashboard --source` and its resolved tree with `audiorouter view tree --json`. The standard layout opts into compact presentation with `compact = true` and named components. Preserve their IDs when adapting its drawers. For a standalone mixer, save the following as `dashboard.luau`, then validate and reload.

```lua
return function(ui, ref)
    return ui.column("voice", {
        ui.preset_picker("pick", ref.selection),
        ui.form("controls", ref.selection.form),
        ui.action("save", "scene.save"),
    })
end
```

Use `audiorouter view reset` to remove the custom dashboard file and restore the standard layout.
