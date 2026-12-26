import { useEffect, useRef, useState } from "react";
import type { AudioDevice } from "../lib/api";
import {
  channelPresets,
  connectionProblem,
  defaultMapping,
  endpoints,
  type Endpoint,
} from "../lib/routing";
import type { AudiorouterConfig, RouteConfig } from "../types";

interface Props {
  config: AudiorouterConfig;
  hardware: AudioDevice[];
  onCreate: (route: RouteConfig) => void;
  onClose?: () => void;
}

function EndpointField({
  input,
  options,
  value,
  onChange,
}: {
  input: boolean;
  options: Endpoint[];
  value: string;
  onChange: (value: string) => void;
}) {
  const label = input ? "入力" : "出力";
  return (
    <label className="grid min-w-0 gap-2 text-xs font-medium">
      <span className={input ? "text-ar-in" : "text-ar-out"}>{label}デバイス</span>
      <select
        className="h-10 w-full min-w-0 truncate rounded-md border border-input bg-background px-2 text-sm text-foreground"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        required
      >
        <option value="">{options.length ? label + "を選択" : "候補がありません"}</option>
        {options.map((o) => (
          <option key={o.alias} value={o.alias}>
            {o.alias}
            {o.alias !== o.device ? " (" + o.device + ")" : ""} ·{" "}
            {o.channels ? o.channels + "ch" : "未検出"}
            {o.isDefault ? " · 既定" : ""}
          </option>
        ))}
      </select>
    </label>
  );
}

export function RouteForm({ config, hardware, onCreate, onClose }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    el?.showModal();
    return () => el?.close();
  }, []);
  const [source, setSource] = useState("");
  const [target, setTarget] = useState("");
  const [preset, setPreset] = useState("");
  const inputs = endpoints(config.devices, hardware, true);
  const outputs = endpoints(config.devices, hardware, false);
  const from = inputs.find((o) => o.alias === source);
  const to = outputs.find((o) => o.alias === target);
  const mappings = channelPresets(from?.channels, to?.channels);
  const mapping =
    mappings.find((m) => m.label === preset) ?? defaultMapping(from?.channels, to?.channels);
  const problem = from && to && connectionProblem(from, to, config.routes);
  const form = (
    <form
      className="route-form"
      onSubmit={(event) => {
        event.preventDefault();
        if (!from || !to || problem) return;
        onCreate({
          from: from.alias,
          to: to.alias,
          from_channels: mapping.from_channels,
          to_channels: mapping.to_channels,
          gain_db: 0,
          mute: false,
        });
      }}
    >
      <h2 id="route-heading" className="text-lg font-semibold">
        {config.routes.length ? "ルートを追加" : "最初のルートを作成"}
      </h2>
      <p className="mt-1 text-xs leading-5 text-muted-foreground">
        音の入力元と出力先を選び、保存すると設定ファイルに反映されます。
      </p>
      <div className="endpoint-fields mt-6">
        <EndpointField
          input
          options={inputs}
          value={from?.alias ?? ""}
          onChange={(v) => {
            setSource(v);
            setPreset("");
          }}
        />
        <EndpointField
          input={false}
          options={outputs}
          value={to?.alias ?? ""}
          onChange={(v) => {
            setTarget(v);
            setPreset("");
          }}
        />
      </div>
      <div className="mt-5 text-xs" aria-live="polite">
        {problem ? (
          <p className="text-ar-gain">{problem}</p>
        ) : from && to ? (
          <label className="flex flex-wrap items-center justify-between gap-2 text-muted-foreground">
            チャンネル
            <select
              className="h-9 rounded-md border border-input bg-background px-2 text-foreground"
              value={mapping.label}
              onChange={(event) => setPreset(event.target.value)}
            >
              {mappings.map((m) => (
                <option key={m.label} value={m.label}>
                  {m.label}　{m.from_channels.join(",")} → {m.to_channels.join(",")}
                </option>
              ))}
            </select>
          </label>
        ) : (
          <p className="text-muted-foreground">
            {inputs.length && outputs.length
              ? "チャンネル数に合わせて割り当てを提案します。"
              : "機器を接続するか、「デバイス追加」で名前を入力してください。"}
          </p>
        )}
      </div>
      <div className="mt-6 flex items-center justify-end gap-3">
        {onClose && (
          <button
            className="rounded-md px-3 py-2 text-sm hover:bg-muted"
            type="button"
            onClick={onClose}
          >
            キャンセル
          </button>
        )}
        <button
          className="primary-action h-10 px-5 text-sm"
          disabled={!from || !to || !!problem}
          type="submit"
        >
          ルートを作成
        </button>
      </div>
    </form>
  );
  return onClose ? (
    <dialog
      ref={dialog}
      aria-labelledby="route-heading"
      onCancel={onClose}
      className="route-dialog"
    >
      {form}
    </dialog>
  ) : (
    form
  );
}
