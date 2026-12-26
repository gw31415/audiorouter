import { useEffect, useRef, useState } from "react";
import type { AudioDevice } from "../lib/api";
import { deviceProblem } from "../lib/routing";
import type { AudiorouterConfig } from "../types";

interface Props {
  config: AudiorouterConfig;
  availableDevices: AudioDevice[];
  initialDevice: string;
  supportsVirtual: boolean;
  onAdd: (name: string, channels?: number) => void;
  onRemove: (index: number) => boolean;
  onClose: () => void;
}

const field =
  "h-10 min-w-0 w-full truncate rounded-md border border-input bg-background px-2 text-sm";

export function DeviceForm({
  config,
  availableDevices,
  initialDevice,
  supportsVirtual,
  onAdd,
  onRemove,
  onClose,
}: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    el?.showModal();
    return () => el?.close();
  }, []);
  const [virtual, setVirtual] = useState(false);
  const [selected, setSelected] = useState(initialDevice);
  const [manual, setManual] = useState("");
  const [draft, setDraft] = useState("");
  const [channels, setChannels] = useState(2);
  const devices = config.virtual_devices;
  const name = virtual ? draft.trim() : selected || manual.trim();
  const existing = config.devices.some((d) => d.device === name);
  const problem = deviceProblem(config, availableDevices, name, virtual);
  return (
    <dialog
      className="route-dialog"
      ref={dialog}
      onCancel={onClose}
      aria-labelledby="device-heading"
    >
      <form
        className="route-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (!name || problem) return;
          onAdd(name, virtual ? channels : undefined);
        }}
      >
        <h2 className="text-lg font-semibold" id="device-heading">
          デバイスを追加
        </h2>
        {supportsVirtual && (
          <fieldset className="mt-4 flex rounded-lg bg-background p-1 text-sm">
            <legend className="sr-only">デバイスの種類</legend>
            {[false, true].map((create) => (
              <label
                key={String(create)}
                className="flex-1 cursor-pointer rounded-md py-2 text-center text-muted-foreground has-checked:bg-muted has-checked:text-foreground has-focus-visible:ring-2 has-focus-visible:ring-ring"
              >
                <input
                  className="sr-only"
                  type="radio"
                  name="kind"
                  checked={virtual === create}
                  onChange={() => setVirtual(create)}
                />
                {create ? "仮想デバイスを作成" : "既存のデバイス"}
              </label>
            ))}
          </fieldset>
        )}
        <div className="mt-5 grid grid-cols-1 gap-4 text-xs">
          {virtual ? (
            <>
              <div className="flex gap-3">
                <label className="grid min-w-0 flex-1 gap-2">
                  デバイス名
                  <input
                    required
                    className={field}
                    value={draft}
                    onChange={(e) => setDraft(e.target.value)}
                    placeholder="例：配信用ミックス"
                  />
                </label>
                <label className="grid gap-2">
                  チャンネル数
                  <select
                    className={field}
                    value={channels}
                    onChange={(e) => setChannels(Number(e.target.value))}
                  >
                    {Array.from({ length: 16 }, (_, i) => (
                      <option key={i} value={i + 1}>
                        {i + 1} ch
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <p className="leading-5 text-muted-foreground">
                出力した音を同じデバイスの入力で受け取れます。macOS
                でドライバを導入し、設定を保存して audiorouter run で反映します。
              </p>
            </>
          ) : (
            <>
              <label className="grid min-w-0 gap-2">
                オーディオデバイス
                <select
                  className={field}
                  value={selected}
                  onChange={(e) => setSelected(e.target.value)}
                >
                  <option value="">一覧から選択、または下に名前を入力</option>
                  {selected && !availableDevices.some((d) => d.name === selected) && (
                    <option value={selected}>{selected} · 未検出</option>
                  )}
                  {availableDevices.map((d) => (
                    <option key={d.name} value={d.name}>
                      {d.name} · 入力 {d.maxInputChannels} / 出力 {d.maxOutputChannels}
                      {devices.some((v) => v.name === d.name) ? " · 仮想" : ""}
                      {config.devices.some((c) => c.device === d.name) ? " · 設定済み" : ""}
                    </option>
                  ))}
                </select>
              </label>
              {!selected && (
                <label className="grid min-w-0 gap-2">
                  デバイス名
                  <input
                    className={field}
                    required
                    value={manual}
                    onChange={(e) => setManual(e.target.value)}
                    placeholder="未接続の機器も名前で追加できます"
                  />
                </label>
              )}
            </>
          )}
        </div>
        {problem && (
          <p role="alert" className="mt-2 text-xs text-ar-gain">
            {problem}
          </p>
        )}
        <div className="mt-5 flex justify-end gap-3 text-sm">
          <button type="button" className="rounded-md px-3 hover:bg-muted" onClick={onClose}>
            閉じる
          </button>
          <button className="primary-action h-10 px-5" disabled={!name || !!problem}>
            {virtual ? "作成して追加" : existing && name ? "グラフで表示" : "追加"}
          </button>
        </div>
        {devices.length > 0 && (
          <section className="mt-5 border-t border-border pt-4">
            <h3 className="text-sm font-medium">設定中の仮想デバイス · {devices.length}</h3>
            <ul className="mt-2 max-h-[25dvh] divide-y divide-border overflow-auto text-sm">
              {devices.map((d, index) => (
                <li className="flex items-center gap-3 py-2" key={index}>
                  <span className="min-w-0 flex-1 break-all">{d.name}</span>
                  <span className="font-mono text-xs text-muted-foreground">{d.channels} ch</span>
                  <button
                    className="rounded px-2 py-1 text-destructive hover:bg-muted"
                    type="button"
                    aria-label={d.name + " を削除"}
                    onClick={() => {
                      if (!onRemove(index)) return;
                      if (selected === d.name) setSelected("");
                      if (manual.trim() === d.name) setManual("");
                    }}
                  >
                    削除
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
      </form>
    </dialog>
  );
}
