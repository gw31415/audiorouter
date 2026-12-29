# AudioRouter

AudioRouter connects selected microphone and playback channels, mixes
them with Gain devices and per-connection mute, and monitors the result. The service
can start at login and follow a headset as it connects and disconnects.

Use the [quick start](guide/quick-start.md) for a first route. The
[native dashboard](guide/dashboard.md) and [CLI](reference/cli.md)
share the same device, preset and scene state. The
[configuration reference](reference/configuration.md) explains how to
write Luau presets with generated controls or define static TOML graphs.
On macOS, [manage devices](guide/dashboard.md#app-audio-inputs) and mix
selected applications with processed voice.
