# Native dashboard

Run `audiorouter dashboard`. The GPUI window connects to the user service over local IPC. Close the window at any time and the routes keep running. For a source build, keep `audiorouter-dashboard` beside `audiorouter`.

On macOS, the resident service running from an [installed AudioRouter app bundle](installation.md#macos-menu-bar-app) in a desktop session adds one menu bar icon. Click the icon to open the dashboard or bring it forward. Secondary-click for quick actions. Closing the main window with the red button or ⌘W removes the dashboard from the Dock and exits the UI process. The menu bar icon and audio service keep running. Use ⌘Q to quit both. Terminal-only, SSH and isolated test launches work without the status icon.

The paths below use the macOS application menus. Use **ファイル** to save presets and **プリセット** to choose one, manage saved versions. On other platforms, use the dashboard’s **プリセット** picker for preset actions and **•••** for the other commands.

## Connect a headset

1. Choose **サービスを開始** if the service is offline. For an empty configuration, choose **初期設定を作成**, then **設定再読込** and review the changes.
2. Open **プリセット → 現在のプリセットを調整…** or use **現在のプリセットを調整…** on the empty patchbay. The starter preset is already selected. For processed voice on macOS, [install Koe](installation.md#optional-macos-components) and select **通話** if necessary.
3. Start with your headphone volume low. Choose **入力**. The connection can start immediately. The starter defaults to **未選択** (`input_device = "@none"`). **出力** defaults to **自動** (`output_device = "@auto"`) and shows the matched output when available. You can select a different eligible output. Save with **ファイル → 上書き保存…** or use **別名で保存…** for the first named version.
4. Check the meters on the active cables. With **通話**, the microphone feeds Koe and the headphone return lets you hear the processed voice. Select **Koe** as the microphone in your call app.

## Windows and navigation

On macOS, the patchbay uses a frosted glass background. It uses Liquid Glass on macOS 26 or later when available and a standard blur otherwise. Device cards and cables stay sharp. Turn on **System Settings → Accessibility → Display → Reduce transparency** for a solid dark background.

Scroll anywhere on the patchbay to zoom around the pointer, including over device cards, arrows and dB values. Scrolling leaves audio levels unchanged.

Selecting a device or cable opens its own inspector window. Switch directly between cables and devices. Use the window’s close button to dismiss it.

**デバイスを追加…**, **設定** and **診断とログ** each open a separate window. Selecting a command again brings that window forward. Use Escape to go back or close a utility, or **⌘W** on macOS (**Ctrl+W** elsewhere) to close the current window. Closing the dashboard closes its utilities without stopping the service.

## Adjust the sound

Click a cable’s level to toggle mute. Drag its dB value vertically to adjust gain. Shift-click the level or click the arrow to inspect channel mappings. In the inspector, click the dB value to enter an exact gain within the preset’s range and step. **ミュート** is a separate switch.

On macOS, click the **Koe** node to open Koe’s SwiftUI controls inside the dashboard. Drag **Pitch** or **Formant** vertically to hear changes as you move. Double-click a dial to reset it to zero. You can close the panel without stopping processing.

The dashboard verifies and loads the signed `/Applications/Koe.app/Contents/Frameworks/KoeUI.dylib`. Koe.app does not need to be running. If the panel cannot load, install a compatible official build in Applications. The audio service handles routing independently of the panel.

Open Koe from **デバイスを管理…** even when the diagram has no Koe cable.
The resident menu process maintains standalone controls when the selected
preset has no Koe assignment. Standalone values have their own save and
reset actions. When a preset assigns Koe, even while waiting for a microphone,
the panel edits temporary preset values. Save the whole preset to keep them.
Settings errors appear in a dialog. If another owner is active, wait for
handoff before changing its settings.

## Choose and save presets

Use **プリセット** to switch presets or choose **自動** to follow the configuration’s selection rule.

On macOS, **プリセット → プリセットを管理…** opens the list without switching audio. Select a row to edit its saved settings on the right. Existing live adjustments stay in effect. A heading marked **一時変更** means edits are temporary. Use **−** to delete an unused preset.

- **現在のプリセットを調整** appears when the preset has additional visible fields. Luau controls the order, visibility, available choices and enabled state of each field. A preset can include switches, text, numeric controls and channel mappings alongside device choices. Drag a slider or dial to hear changes, double-click to reset to the declared default, or select its value to type a number. For a matrix, edit the channel assignments and choose **適用**. Adjust Koe on its node.
- Choose **別名で保存…** to keep a named version. With a modified saved version selected, **上書き保存…** updates it. **一時的な変更を取り消す…** discards live parameter changes.
- Koe knobs change the live sound. **別名で保存…** and **上書き保存…** save pitch and formant with the entire preset. Standalone Koe keeps its own local settings.
- The CLI calls a named set of preset parameters a *scene*. For example, `audiorouter scene apply desk` selects **desk** in this same picker.

For a preset that uses Koe, **別名で保存…** and **上書き保存…** include manual wiring changes together with the preset settings. A manual patch without a processor is saved as a static preset. Saving does not reload files. If reloading would replace your manual wiring, the dashboard warns you before applying the change.

## Edit the patchbay

The diagram groups related inputs and outputs on one device card when the service can verify their physical relationship. Each direction has its own meter.

Click anywhere along a cable or its arrow to inspect that connection. Click a card or its meter to open the device settings. A virtual device opens its editor directly. Koe and AppCapture devices open their own settings. Hardware cards show channel use, the resolved system device where applicable and a shortcut to Audio MIDI Setup. Click a port to select its cable. Shared ports open the device’s connection list. Click another cable or device to switch directly, or click the background to clear the selection.

On macOS, right-click or Control-click a cable, arrow, level or single-connection port. Check the endpoints and channels at the top of the menu before muting or deleting the connection. A shared mute parameter can only be changed outside this menu. Apply or discard pending wiring before changing channel assignments or deleting a connection.

Right-click a card for settings and **接続一覧を表示**. For a virtual output, **出力リミッター（LIM・全プリセット共通）** toggles limiting across presets, including when the card is pinned without a cable. A hardware output with one unambiguous routing alias offers a limiter change with confirmation. Mute individual cables from their connection menus. **配線図から取り除く** removes an unconnected card from the diagram and keeps the device. Right-click the background to add a device or adjust the layout.

Choose **オーディオ → デバイスを追加…** on macOS or **••• → デバイスを追加…** elsewhere. The list omits devices already on the routing diagram. On macOS, search **登録済みの機器** or select a device type with an available endpoint, then choose **配線図に追加**. To create another virtual device, select its type directly and choose **作成して追加**. Use **未接続の機器 → 配線図に仮置き** to reserve a card by name. Drag a green input port to a blue output port. Select a channel mapping and choose **下書きに追加**. Review the draft before applying it. Device changes can invalidate a draft.

Drag a card to move it or the background to pan. Scroll vertically over the diagram to zoom around the pointer. Scrolling over a cable’s dB value also zooms. Drag the value vertically to change gain. Open **AudioRouter → 設定 → 配線図** for the zoom slider. Choose **等倍に戻す** for 100% zoom or **表示を中央に戻す** to center the cards at the current zoom.

Choose **機器を整列** to arrange the visible cards once. You can drag them again afterward. **機器の位置を固定** prevents moving or arranging cards. You can still pan, center and zoom. Positions and arrangement stay local and are excluded from undo history.

On macOS, **デバイスを追加… → 仮想ミックス** creates a virtual device. Enter a display name, select 1–16 channels and choose **作成して追加**. The optional **ID** is the stable identifier referenced by presets. Leave it blank for automatic assignment. **低遅延モード** defaults to on. Turn it off to prioritize recording synchronization. In **オーディオ → デバイスを管理…**, select a device on the left to edit its settings on the right. Use **配線図に追加** to place it on the diagram or **配線図で表示** to locate it. The **+** and **−** buttons add and remove devices. For a device that supports renaming, click the pencil beside its name in the right pane. Renaming preserves the device identity. Renaming a virtual mix republishes it and can briefly interrupt audio. Disconnect active routes before deleting a device.

**出力リミッター（LIM）** limits the combined audio AudioRouter sends to a virtual device. Switch it on when creating or editing the device, or from **接続設定** on any cable feeding it. The setting is shared across all presets and all routes to that device. It does not process audio written directly by other apps. **LIM** on a card or in the virtual device list indicates that the limiter is enabled, even if the card has no cables. For a physical output the switch still changes the current wiring.

Open **AudioRouter → 設定… → 仮想デバイス** and choose 44100 or 48000 Hz for all virtual devices. The **一般** tab controls the routing engine separately. Switch away from presets using these devices and disconnect their routes before changing the rate. To review edits to `virtual.toml`, choose **差分を確認**. Check additions, removals and changes before choosing **変更を適用…**. A changed file requires a fresh review.

## Service controls

- Choose **プリセット → オフ** to stop routing while keeping the service running. The patchbay dims and displays **AudioRouterはオフです**. While it is dimmed, clicking, dragging and scrolling cannot edit or zoom the wiring. Choose **オンにする** in the center to resume with your current wiring and live adjustments, even if the patchbay is empty. With the patchbay focused, press Return or Space to resume. **Reduce motion** skips the fade. When manual wiring or a pending draft exists, **現在の配線** resumes the active wiring and leaves the draft unapplied.
- On macOS, **AudioRouter → AudioRouter を終了** (⌘Q) stops the service and closes the dashboard. You can also secondary-click the menu bar icon and choose **AudioRouter を終了**. Closing the window alone keeps the service running. Reopen the installed app in Finder to start the service again.
- **ウインドウ → 診断とログ** shows diagnostics, pending wiring changes and service logs.
- **AudioRouter → 設定** contains sample rate and buffer size. Changing these can briefly interrupt audio. Choose **サンプルレート → その他…** for a custom integer rate supported by the hardware. Match AudioRouter virtual devices to their shared rate. AppCapture inputs always use 48 kHz. Choose **バッファサイズ → その他…** to enter a buffer size from 1 to 8192 frames. The value 15 selects **自動**. Choose **自動** to resume automatic negotiation.
- Choose **設定 → 設定フォルダを開く** to open the active configuration directory and edit [configuration files](../reference/configuration.md) in your editor. Use `audiorouter config paths --json` to locate them. Choose **ファイル → 設定を再読み込み…** to review and apply file changes.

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

### Changing a physical device in a static patch

Click the device card and choose **別名・参照先を編集…** or **別名・参照先・LIMを編集…** for the alias you want to change. The count includes every connection using that alias. A card can represent several aliases. The alias labels the patch only. Keeping the current reference preserves a name lookup or fixed ID as configured. Choosing a device fixes its ID, even if another device has the same name. Only compatible physical endpoints are offered. For outputs, **出力リミッター（LIM）** applies to that alias.

Review before applying. This switches the current wiring to manual control and detaches it from the preset and scene. It leaves the saved files and startup choice intact. Use **ファイル → 別名で保存…** for a new saved copy. Finish or discard drafts first. For dynamic presets, processors, app audio and virtual destinations use their dedicated controls.

### App audio inputs

Under **デバイスを追加…**, choose an existing device or create an
**アプリ音声入力** named **アプリ音声**. Open its settings and check the
source apps. AppCapture remembers the selection for that input across
presets. AppCapture supplies the source list for the open input only. A saved selection can play as soon as an unmuted route or direct
reader uses the input and macOS allows access. Opening settings or
applying a preset can restore that sound. Closing settings keeps it playing.

For a call, create or reuse a stereo **仮想ミックス** named **AU WET**.
Connect the microphone to Koe, then Koe to **AU WET**. Connect **アプリ音声**
to the same **AU WET** and apply the patch. Choose **AU WET** in the call
app. Adjust each cable independently. Muting the app cable leaves voice
and direct readers of **アプリ音声** alone. Clear every checkbox to silence
that input for all readers.

The diagram shows connected devices and cards you explicitly added.
Removing an unconnected card preserves the device and selection. To delete
the device itself, release readers, remove route references, change any
system defaults that use it and use **デバイスを管理…**. Deleting the
input also loses its selection. See the [preset example](../reference/configuration.md#selected-application-audio).
