import {
  effectiveName,
  type AudiorouterConfig,
  type VirtualDeviceConfig,
  type DeviceConfig,
  type RouteConfig,
} from "../types";
import type { AudioDevice } from "./api";

// Use draft channel counts until the driver applies the saved configuration.
export function routingDevices(hardware: AudioDevice[], virtual: VirtualDeviceConfig[]) {
  const devices = new Map(hardware.map((d) => [d.name, d]));
  for (const { name, channels } of virtual) {
    const existing = devices.get(name);
    devices.set(name, {
      name,
      maxInputChannels: channels,
      maxOutputChannels: channels,
      isDefaultInput: existing?.isDefaultInput ?? false,
      isDefaultOutput: existing?.isDefaultOutput ?? false,
    });
  }
  return [...devices.values()];
}

export interface Endpoint {
  alias: string;
  device: string;
  channels?: number;
  isDefault?: boolean;
}

// Keep aliases (including offline devices) selectable and reuse configured
// hardware rather than silently creating another alias for the same device.
export function endpoints(devices: DeviceConfig[], hardware: AudioDevice[], input: boolean) {
  const byName = new Map(hardware.map((d) => [d.name, d]));
  const used = new Set(devices.flatMap((d) => [effectiveName(d), d.device]));
  const options: Endpoint[] = [];
  for (const d of [
    ...devices,
    ...hardware.filter((h) => !used.has(h.name)).map((h) => ({ name: "", device: h.name })),
  ]) {
    const hw = byName.get(d.device);
    const channels = input ? hw?.maxInputChannels : hw?.maxOutputChannels;
    const alias = effectiveName(d);
    if (channels === 0 || !alias.trim() || !d.device.trim()) continue;
    options.push({
      alias,
      device: d.device,
      channels,
      isDefault: input ? hw?.isDefaultInput : hw?.isDefaultOutput,
    });
  }
  return options;
}

export function channelPresets(inputs?: number, outputs?: number) {
  const mono = { label: "モノラル", from_channels: [1], to_channels: [1] };
  const dual = { label: "モノラル → 左右", from_channels: [1, 1], to_channels: [1, 2] };
  const stereo = { label: "ステレオ", from_channels: [1, 2], to_channels: [1, 2] };
  if (outputs === 1) return [mono];
  if (inputs === 1) return [mono, dual];
  return [mono, dual, stereo];
}

export function defaultMapping(inputs?: number, outputs?: number) {
  const choices = channelPresets(inputs, outputs);
  return inputs && outputs ? choices[choices.length - 1] : choices[0];
}

export function connectionProblem(from: Endpoint, to: Endpoint, routes: RouteConfig[]) {
  if (from.alias === to.alias) return "入力と出力には別のデバイスを選んでください。";
  if (routes.some((r) => r.from === from.alias && r.to === to.alias)) {
    return "このルートは作成済みです。チャンネルはルート設定で追加できます。";
  }
}

export function deviceProblem(
  config: AudiorouterConfig,
  available: AudioDevice[],
  name: string,
  virtual: boolean,
) {
  if (virtual) {
    if (config.virtual_devices.length >= 32) return "仮想デバイスは32台までです。";
    if (![44100, 48000].includes(config.engine.sample_rate))
      return "サンプルレートを 44100 または 48000 Hz に設定してください。";
    if (new TextEncoder().encode(name).length > 127 || /\p{Cc}/u.test(name))
      return "制御文字を使わず、UTF-8で127バイト以内にしてください。";
    if (available.some((d) => d.name === name))
      return "このデバイスは「既存のデバイス」から選択できます。";
  }
  if (name && config.devices.some((d) => effectiveName(d) === name && d.device !== name))
    return "この名前は別のデバイスのエイリアスに使われています。";
}
