# Quick start

Use headphones and start at a low volume. The supplied **入力 → 出力**
preset (`record`) monitors your microphone without writing a recording.
The **通話** preset (`voice`) requires the [Koe app and driver](installation.md)
on macOS.

## First launch

```sh
audiorouter service start
audiorouter config init
audiorouter config check
audiorouter config reload
audiorouter dashboard
```

Choose a preset in the [dashboard](dashboard.md). The controls come from
that preset's Luau definition. You can see them even before connecting a
device. Select **入力** to choose a microphone. **出力** defaults to **自動**
on a fresh setup. When the service identifies matching headphones, the
automatic choice includes their name. Otherwise choose confirmed headphones
from the list. Once both devices are ready, the route can carry audio immediately.

Changes to the current preset take effect live. Choose **別名で保存…** to
create a named copy. To keep changes to a selected named copy, choose
**上書き保存…**. Closing the dashboard leaves the service running.
Selecting the startup preset is a separate operation.

## The same setup from the CLI

After initialization and reload, list the choices for the direct monitor.
Copy the input endpoint ID into the shell variable `INPUT_ID`.

```sh
audiorouter preset form record --json
audiorouter preset apply record --set "input_device=$INPUT_ID" --set output_device=@auto
audiorouter route list
```

If the microphone and headphones are separate, choose an ID from the
`output_device` options and run `audiorouter param set "output_device=$OUTPUT_ID"`.
An explicitly chosen endpoint stays selected while unplugged. Speakers
and unknown outputs are excluded from the supplied presets' monitor choices.

```sh
audiorouter route explain record
```

Check the source and destination in the route description. Save
the current settings, select that named copy, adjust its gain and save again.

```sh
audiorouter status --json
audiorouter scene save quiet
audiorouter scene apply quiet
audiorouter param set gain_db=-18
audiorouter scene save quiet --overwrite
audiorouter startup set scene quiet
```

To start the service at login, use `audiorouter service enable --now` from
its permanent location. Choose **プリセット → オフ** to stop routing and
**オンにする** to resume. To stop the service, use `audiorouter service stop`
or choose **AudioRouter → AudioRouter を終了** on macOS.

## Processed voice on macOS

With the compatible Koe app and driver installed, select the supplied named preset
`desk` and set its input. Check the resulting routes.

```sh
audiorouter scene apply desk --set "input_device=$INPUT_ID" --set output_device=@auto
audiorouter route list
```

The `send` route connects the microphone to Koe. When available, the
`return` route sends the processed voice to your headphones. Choose Koe as
the calling app's input. You can adjust the return level on its Gain card.

Click **Koe** for the embedded voice controls. In the CLI, use

```sh
audiorouter processor get voice_fx
audiorouter processor set voice_fx --set pitch=2 --set formant=1
audiorouter scene save desk --overwrite
```

Voice adjustments are temporary until you save the entire scene, including
device choices. To discard only temporary voice adjustments before saving,
run `audiorouter processor reset voice_fx`. The command
`audiorouter processor open-ui voice_fx` opens the optional Koe panel. Use `selection auto` to follow the selection rule now
and `startup set auto` for future launches.
