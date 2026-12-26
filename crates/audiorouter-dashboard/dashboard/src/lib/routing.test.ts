import { expect, test } from "vite-plus/test";
import {
  configToFlow,
  createRouteEdge,
  flowToConfig,
  newDeviceNode,
  recomputeNodeData,
} from "../components/flow-utils";
import { createEmptyConfig } from "../types";
import {
  channelPresets,
  connectionProblem,
  defaultMapping,
  endpoints,
  deviceProblem,
  routingDevices,
} from "./routing";

const mic = {
  name: "Mic",
  maxInputChannels: 1,
  maxOutputChannels: 0,
  isDefaultInput: true,
  isDefaultOutput: false,
};
const phones = {
  name: "Phones",
  maxInputChannels: 0,
  maxOutputChannels: 2,
  isDefaultInput: false,
  isDefaultOutput: true,
};

test("only lists suitable hardware, keeps aliases and offline devices", () => {
  const devices = [
    { name: "voice", device: "Mic", limiter: false },
    { name: "", device: "Offline", limiter: false },
  ];
  const hardware = [mic, phones];
  expect(endpoints(devices, hardware, true).map((d) => d.alias)).toEqual(["voice", "Offline"]);
  expect(endpoints(devices, hardware, false).map((d) => d.alias)).toEqual(["Offline", "Phones"]);
});

test("selects compatible defaults and handles unknown hardware conservatively", () => {
  expect(defaultMapping(1, 2)).toMatchObject({ from_channels: [1, 1], to_channels: [1, 2] });
  expect(defaultMapping(2, 2)).toMatchObject({ from_channels: [1, 2], to_channels: [1, 2] });
  expect(channelPresets(2, 1)).toHaveLength(1);
  expect(defaultMapping(undefined, 2)).toMatchObject({ from_channels: [1], to_channels: [1] });
});

test("rejects self connections and existing routes, allows the return path", () => {
  const a = { alias: "a", device: "a" },
    b = { alias: "b", device: "b" };
  const routes = [
    { from: "a", to: "b", from_channels: [1], to_channels: [1], gain_db: 0, mute: false },
  ];
  expect(connectionProblem(a, a, [])).toBeTruthy();
  expect(connectionProblem(a, b, routes)).toBeTruthy();
  expect(connectionProblem(b, a, routes)).toBeUndefined();
});

test("keeps duplicate aliases editable so validation can reject them", () => {
  const cfg = createEmptyConfig();
  cfg.devices = [
    { name: "voice", device: "A", limiter: false },
    { name: "voice", device: "B", limiter: true },
  ];
  const flow = configToFlow(cfg);
  expect(new Set(flow.nodes.map((n) => n.id)).size).toBe(2);
  expect(flowToConfig(flow, cfg)).toEqual(cfg);
});

test("stereo duplication survives serialization and channel counts follow edits", () => {
  const cfg = createEmptyConfig();
  const nodes = [newDeviceNode("mic", []), newDeviceNode("phones", [])];
  const edges = [createRouteEdge(nodes[0], nodes[1], 0, defaultMapping(1, 2))];
  const draft = flowToConfig({ nodes, edges }, cfg);
  expect(draft.routes[0]).toMatchObject({
    from: "mic",
    to: "phones",
    from_channels: [1, 1],
    to_channels: [1, 2],
  });
  expect(flowToConfig(configToFlow(draft), cfg)).toEqual(draft);
  expect(recomputeNodeData(nodes, draft)[1].data.channels).toMatchObject({ chOut: 2 });
  expect(recomputeNodeData(nodes, cfg)[1].data.channels).toMatchObject({ chOut: 0 });
});

test("virtual devices are routable before discovery and keep draft channel counts", () => {
  const cfg = createEmptyConfig();
  cfg.virtual_devices = [{ name: "Bus", channels: 4, low_latency: false }];
  const hardware = routingDevices([mic], cfg.virtual_devices);
  for (const input of [true, false]) {
    expect(endpoints([], hardware, input)).toContainEqual(
      expect.objectContaining({ alias: "Bus", channels: 4 }),
    );
  }
  expect(
    routingDevices(hardware, [{ name: "Bus", channels: 8 }]).filter((d) => d.name === "Bus"),
  ).toEqual([expect.objectContaining({ maxInputChannels: 8, maxOutputChannels: 8 })]);
  expect(flowToConfig(configToFlow(cfg), cfg)).toEqual(cfg);
});

test("device form distinguishes existing hardware, manual names and virtual creation", () => {
  const cfg = createEmptyConfig();
  cfg.virtual_devices = [{ name: "Bus", channels: 2 }];
  cfg.devices = [{ name: "Voice", device: "Mic", limiter: false }];
  const available = routingDevices([mic], cfg.virtual_devices);
  for (const name of ["Mic", "Bus"]) {
    expect(deviceProblem(cfg, available, name, false)).toBeUndefined();
    expect(deviceProblem(cfg, available, name, true)).toBeTruthy();
  }
  for (const virtual of [false, true]) {
    expect(deviceProblem(cfg, available, "Offline", virtual)).toBeUndefined();
    expect(deviceProblem(cfg, available, "Voice", virtual)).toBeTruthy();
  }
});

test("device form enforces virtual-only limits", () => {
  const cfg = createEmptyConfig();
  expect(deviceProblem(cfg, [], "あ".repeat(42), true)).toBeUndefined();
  expect(deviceProblem(cfg, [], "あ".repeat(43), true)).toBeTruthy();
  expect(deviceProblem(cfg, [], "a\tb", true)).toBeTruthy();
  cfg.engine.sample_rate = 96000;
  expect(deviceProblem(cfg, [], "Bus", true)).toBeTruthy();
  expect(deviceProblem(cfg, [], "Bus", false)).toBeUndefined();
  cfg.engine.sample_rate = 44100;
  cfg.virtual_devices = Array.from({ length: 32 }, (_, i) => ({ name: String(i), channels: 1 }));
  expect(deviceProblem(cfg, [], "Bus", true)).toBeTruthy();
  expect(deviceProblem(cfg, [], "Bus", false)).toBeUndefined();
});
