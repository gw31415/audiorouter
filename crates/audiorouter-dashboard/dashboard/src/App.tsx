import {
  useEdgesState,
  useNodesState,
  type Connection,
  type EdgeChange,
  type NodeChange,
} from "@xyflow/react";
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import audiorouterLogoSvg from "../../../../assets/audiorouter.svg?raw";
import { DeviceForm } from "./components/DeviceForm";
import { EngineBar } from "./components/EngineBar";
import type { DeviceNodeData, RouteEdgeData } from "./components/flow-types";
import {
  applyAutoLayout,
  configToFlow,
  createRouteEdge,
  flowToConfig,
  newDeviceNode,
  recomputeNodeData,
} from "./components/flow-utils";
import { FlowCanvas } from "./components/FlowCanvas";
import { LogPanel, type LogLine } from "./components/LogPanel";
import { RouteForm } from "./components/RouteForm";
import { SidePanel } from "./components/SidePanel";
import type { Selection } from "./components/SidePanel";
import { TomlPreview } from "./components/TomlPreview";
import { ValidationPanel } from "./components/ValidationPanel";
import {
  api,
  type AudioDevice,
  type ConfigStatusResponse,
  type ValidationError,
  type ValidationWarning,
} from "./lib/api";
import { cascadeHidden, disconnectedDeviceNames } from "./lib/graph";
import { routingDevices } from "./lib/routing";
import type { AudiorouterConfig, DeviceConfig, RouteConfig } from "./types";
import { createEmptyConfig, effectiveName } from "./types";

type LoadState = "loading" | "loaded" | "error";
type BottomTab = "validation" | "toml" | "log";
type ValidationIssue = ValidationError | ValidationWarning;

const DARK_HEADER_LOGO_STYLE = {
  "--audiorouter-logo-router": "#E4E5E8",
} as CSSProperties;

function configFingerprint(config: AudiorouterConfig): string {
  return JSON.stringify(config);
}

function emptyConfigStatus(): ConfigStatusResponse {
  return {
    errors: [],
    warnings: [],
    unavailableInputs: [],
    unavailableOutputs: [],
    disabledRouteIndices: [],
    missingDeviceAliases: [],
  };
}

function indexedPath(text: string, section: "devices" | "routes"): number | null {
  const singular = section === "devices" ? "device" : "route";
  const match = text.match(new RegExp(`\\b(?:${section}|${singular})\\[(\\d+)\\]`));
  if (!match) return null;
  const index = Number.parseInt(match[1] ?? "", 10);
  return Number.isFinite(index) ? index : null;
}

function quotedValues(text: string): string[] {
  return Array.from(text.matchAll(/["“”]([^"“”]+)["“”]/g), (match) => match[1] ?? "").filter(
    Boolean,
  );
}

export default function App() {
  const [config, setConfig] = useState<AudiorouterConfig>(createEmptyConfig);
  const [loadState, setLoadState] = useState<LoadState>("loading");
  const [loadError, setLoadError] = useState("");
  const [newFile, setNewFile] = useState(false);
  const [addingRoute, setAddingRoute] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [configPath, setConfigPath] = useState("");
  const [saveState, setSaveState] = useState<"idle" | "saving" | "error">("idle");
  const [savedConfigFingerprint, setSavedConfigFingerprint] = useState<string | null>(null);
  const [configStatus, setConfigStatus] = useState<ConfigStatusResponse>(() => emptyConfigStatus());
  const [activeBottomTab, setActiveBottomTab] = useState<BottomTab | null>(null);
  const [renderedBottomTab, setRenderedBottomTab] = useState<BottomTab | null>(null);
  const [tomlPreview, setTomlPreview] = useState("");
  const [selection, setSelection] = useState<Selection>({ kind: "none" });
  const [isInteractive, setIsInteractive] = useState(true);

  // ── Device visibility toggles (mirror tui.rs 'h'/'H' keys) ──
  // showDisconnected: show devices not participating in any route
  // showMissing:  show devices whose hardware is not found on the system
  const [showDisconnected, setShowDisconnected] = useState(false);
  // Mirrors tui.rs default: missing devices are shown (dimmed) unless hidden with H.
  const [showMissing, setShowMissing] = useState(true);

  // ── Known CoreAudio devices (for autocomplete + missing detection) ──
  const [hardware, setAvailableDevices] = useState<AudioDevice[]>([]);
  const [supportsVirtual, setSupportsVirtual] = useState(false);
  const [addingDevice, setAddingDevice] = useState<string | null>(null);
  const availableDevices = useMemo(
    () => routingDevices(hardware, config.virtual_devices),
    [hardware, config.virtual_devices],
  );

  // React Flow state
  const initial = useMemo(() => configToFlow(config), []);
  const [nodes, setNodes, onNodesChange] = useNodesState(initial.nodes);
  const [edges, setEdges, onEdgesChange] = useEdgesState(initial.edges);

  // Loading and reloading share the same reset path. Ignore responses
  // from an earlier mount (including React StrictMode's first mount).
  const [loadVersion, setLoadVersion] = useState(0);
  useEffect(() => {
    let cancelled = false;
    void api
      .loadConfig()
      .then((res) => {
        if (cancelled) return;
        setSupportsVirtual(res.supports_virtual_devices);
        setConfig(res.config);
        setConfigPath(res.path);
        setNewFile(!res.exists);
        const flow = configToFlow(res.config);
        setNodes(flow.nodes);
        setEdges(flow.edges);
        setSavedConfigFingerprint(configFingerprint(flowToConfig(flow, res.config)));
        setSaveState("idle");
        setConfigStatus(emptyConfigStatus());
        setSelection({ kind: "none" });
        setConfigFileChanged(false);
        setSaveError("");
        setLoadState("loaded");
        if (!flow.nodes.length) setIsInteractive(true);
      })
      .catch((e) => {
        if (cancelled) return;
        setLoadError(e instanceof Error ? e.message : String(e));
        setLoadState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [loadVersion, setNodes, setEdges]);

  // ── SSE: listen for device changes pushed from audiorouter-dashboard-api ──
  // When CoreAudio devices connect/disconnect, the backend emits
  // `devices_changed` events. We refresh the device list and config status
  // so the UI reflects the new connectivity without manual refresh.
  const [sseDeviceVersion, setSseDeviceVersion] = useState(0);
  const [configFileChanged, setConfigFileChanged] = useState(false);
  const [logLines, setLogLines] = useState<LogLine[]>([]);

  useEffect(() => {
    let cancelled = false;
    void api
      .listDevices()
      .then((res) => {
        if (!cancelled) setAvailableDevices(res.all);
      })
      .catch(() => {
        /* Manual entry is still available. */
      });
    return () => {
      cancelled = true;
    };
  }, [sseDeviceVersion, loadVersion]);

  useEffect(() => {
    const es = new EventSource("/api/events");

    es.addEventListener("devices_changed", () => {
      setSseDeviceVersion((v) => v + 1);
    });

    es.addEventListener("config_changed", () => {
      setConfigFileChanged(true);
    });

    es.addEventListener("log", (e: MessageEvent) => {
      try {
        const data = JSON.parse(e.data) as { level: string; message: string; timestamp: string };
        setLogLines((prev) => [
          ...prev,
          { level: data.level, message: data.message, timestamp: data.timestamp },
        ]);
      } catch {
        // ignore malformed log events
      }
    });

    es.onerror = () => {
      // EventSource auto-reconnects; nothing to do here
    };

    return () => {
      es.close();
    };
  }, []);

  // ── Derive config from flow state ──────────────────────
  const currentConfig = useMemo(
    () => flowToConfig({ nodes, edges }, config),
    [nodes, edges, config],
  );
  const currentConfigFingerprint = useMemo(() => configFingerprint(currentConfig), [currentConfig]);
  const isDirty =
    savedConfigFingerprint !== null && currentConfigFingerprint !== savedConfigFingerprint;

  // Selection and layout changes are local. Only validate actual edits, and
  // keep a failed preview separate from the validation result.
  const [checkedConfig, setCheckedConfig] = useState<string | null>(null);
  const [validationFailed, setValidationFailed] = useState(false);
  useEffect(() => {
    if (loadState !== "loaded") return;
    let cancelled = false;
    setCheckedConfig(null);
    setTomlPreview("");
    setValidationFailed(false);
    const timer = window.setTimeout(() => {
      const draft = JSON.parse(currentConfigFingerprint) as AudiorouterConfig;
      void api
        .statusConfig(draft)
        .then((status) => {
          if (cancelled) return;
          setConfigStatus(status);
          setCheckedConfig(currentConfigFingerprint);
        })
        .catch(() => {
          if (!cancelled) setValidationFailed(true);
        });
      void api
        .previewConfig(draft)
        .then((preview) => {
          if (!cancelled) setTomlPreview(preview.raw);
        })
        .catch(() => {
          if (!cancelled) setTomlPreview("# TOML プレビューを取得できませんでした");
        });
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [currentConfigFingerprint, sseDeviceVersion, loadState]);

  useEffect(() => {
    if (!isDirty) return;
    const warn = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = true;
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [isDirty]);

  const allErrors = configStatus.errors;
  const clientWarnings = configStatus.warnings;

  // ── Compute device visibility (mirrors tui.rs) ──────────
  // Use effective names throughout (name="" → device)
  const deviceNames = currentConfig.devices.map((d) => d.name || d.device);
  const routeEdges = currentConfig.routes.map((r) => ({
    from: r.from,
    to: r.to,
  }));

  // Device inventory is still kept client-side for autocomplete and channel badges.
  const availableByName = useMemo(
    () => new Map(availableDevices.map((d) => [d.name, d])),
    [availableDevices],
  );

  // Availability and disabled-route semantics come from audiorouter-core via
  // /api/config/status. Keep React-specific visibility/cascade logic local.
  const unavailableInputs = useMemo(
    () => new Set(configStatus.unavailableInputs),
    [configStatus.unavailableInputs],
  );
  const unavailableOutputs = useMemo(
    () => new Set(configStatus.unavailableOutputs),
    [configStatus.unavailableOutputs],
  );
  const missingSet = useMemo(
    () => new Set(configStatus.missingDeviceAliases),
    [configStatus.missingDeviceAliases],
  );
  const disabledRouteIndices = useMemo(
    () => new Set(configStatus.disabledRouteIndices),
    [configStatus.disabledRouteIndices],
  );

  // Disconnected devices: not participating in any route
  const disconnectedSet = useMemo(
    () => new Set(disconnectedDeviceNames(deviceNames, routeEdges)),
    [deviceNames, routeEdges],
  );

  // Build the initial hidden set based on toggle states
  const hiddenSet = useMemo(() => {
    const hidden = new Set<string>();
    if (!showDisconnected) {
      for (const name of disconnectedSet) hidden.add(name);
    }
    if (!showMissing) {
      for (const name of missingSet) hidden.add(name);
    }
    // Cascade: after hiding, devices that lose all routes also get hidden
    return cascadeHidden(deviceNames, routeEdges, hidden);
  }, [disconnectedSet, missingSet, showDisconnected, showMissing, deviceNames, routeEdges]);

  // Counters for toggle button badges
  const disconnectedCount = disconnectedSet.size;
  const missingCount = missingSet.size;

  // Apply resolved availability to graph data for rendering.
  // This mirrors tui.rs:
  // - draw_device_node dims unavailable aliases
  // - draw_edge dims/OFFs routes where route_enabled(index) is false
  const resolvedNodes = useMemo(
    () =>
      recomputeNodeData(nodes, currentConfig).map((node) => {
        const data = node.data as DeviceNodeData;
        const alias = data.name || data.device;
        const hardware = availableByName.get(data.device);
        const totalIn = hardware?.maxInputChannels ?? data.channels.totalIn;
        const totalOut = hardware?.maxOutputChannels ?? data.channels.totalOut;
        const hardwareMissing = missingSet.has(alias);
        return {
          ...node,
          data: {
            ...data,
            channels: {
              ...data.channels,
              totalIn,
              totalOut,
            },
            missingInput: unavailableInputs.has(alias) || hardwareMissing,
            missingOutput: unavailableOutputs.has(alias) || hardwareMissing,
          },
        };
      }),
    [nodes, currentConfig, availableByName, missingSet, unavailableInputs, unavailableOutputs],
  );

  const resolvedEdges = useMemo(
    () =>
      edges.map((edge, index) => {
        const data = edge.data as RouteEdgeData | undefined;
        if (!data) return edge;
        const disabled = disabledRouteIndices.has(index);
        return {
          ...edge,
          animated: !data.mute && !disabled,
          data: {
            ...data,
            disabled,
          },
        };
      }),
    [edges, disabledRouteIndices],
  );

  // ── Filtered flow state for rendering ───────────────────
  const { filteredNodes, filteredEdges } = useMemo(() => {
    // Selected items are always shown regardless of filters.
    const pinnedNodeIds = new Set<string>();
    if (selection.kind === "device") {
      pinnedNodeIds.add(selection.id);
    } else if (selection.kind === "edge") {
      const selectedEdge = resolvedEdges.find((e) => e.id === selection.id);
      if (selectedEdge) {
        pinnedNodeIds.add(selectedEdge.source);
        pinnedNodeIds.add(selectedEdge.target);
      }
    }

    const isHiddenNode = (n: (typeof resolvedNodes)[number]) => {
      if (pinnedNodeIds.has(n.id)) return false;

      const d = n.data as DeviceNodeData;
      const alias = d.name || d.device;
      return !!alias && hiddenSet.has(alias);
    };

    const filteredNodes = resolvedNodes.filter((n) => !isHiddenNode(n));
    const visibleNodeIds = new Set(filteredNodes.map((n) => n.id));

    const filteredEdges = resolvedEdges
      .filter((e) => {
        if (selection.kind === "edge" && e.id === selection.id) return true;
        return visibleNodeIds.has(e.source) && visibleNodeIds.has(e.target);
      })
      .sort((a, b) => {
        // Selected edges render last (on top). Among non-selected, dim edges
        // render before non-dim so non-dim paths appear above dim paths.
        if (a.selected !== b.selected) return a.selected ? 1 : -1;
        const ad = a.data as RouteEdgeData | undefined;
        const bd = b.data as RouteEdgeData | undefined;
        const aDim = ad?.disabled || ad?.mute ? 0 : 1;
        const bDim = bd?.disabled || bd?.mute ? 0 : 1;
        return aDim - bDim;
      });
    return { filteredNodes, filteredEdges };
  }, [resolvedNodes, resolvedEdges, hiddenSet, selection]);

  // ── Edit guard ──────────────────────────────────────────
  // Single source of truth for the lock check.
  // Every callback that mutates config must call this first.
  // Acts as a safety net even when a UI component forgets disabled={!isInteractive}.
  const canEdit = useCallback(
    (): boolean => isInteractive && loadState === "loaded",
    [isInteractive, loadState],
  );

  // ── Flow callbacks ──────────────────────────────────────

  // Filter out destructive/positional changes when the canvas is locked.
  // "remove" changes are triggered by the Delete key; "position" by dragging.
  const handleNodesChange = useCallback(
    (changes: NodeChange[]) => {
      if (!canEdit()) {
        const safe = changes.filter((c) => c.type !== "remove" && c.type !== "position");
        if (safe.length > 0) onNodesChange(safe);
        return;
      }
      onNodesChange(changes);
    },
    [canEdit, onNodesChange],
  );

  const handleEdgesChange = useCallback(
    (changes: EdgeChange[]) => {
      if (!canEdit()) {
        const safe = changes.filter((c) => c.type !== "remove");
        if (safe.length > 0) onEdgesChange(safe);
        return;
      }
      onEdgesChange(changes);
    },
    [canEdit, onEdgesChange],
  );

  const handleConnect = useCallback(
    (conn: Connection) => {
      if (!canEdit() || conn.source === conn.target) return;
      const sourceNode = nodes.find((n) => n.id === conn.source);
      const targetNode = nodes.find((n) => n.id === conn.target);
      if (!sourceNode || !targetNode) return;
      const existing = edges.find((e) => e.source === conn.source && e.target === conn.target);
      const edge = existing ?? createRouteEdge(sourceNode, targetNode, edges.length);
      if (!existing) setEdges((eds) => [...eds, edge]);
      setSelection({ kind: "edge", id: edge.id });
    },
    [canEdit, nodes, edges, setEdges],
  );

  const handleCreateRoute = (route: RouteConfig) => {
    if (!canEdit()) return;
    const nextNodes = [...nodes];
    function resolve(alias: string) {
      const existing = nextNodes.find((n) => effectiveName(n.data as DeviceNodeData) === alias);
      if (existing) return existing;
      const node = newDeviceNode(alias, nextNodes);
      nextNodes.push(node);
      return node;
    }
    const edge = createRouteEdge(resolve(route.from), resolve(route.to), edges.length, route);
    const nextEdges = [...edges, edge];
    // Keep manual placements when connecting two existing devices.
    if (nextNodes.length !== nodes.length || edges.length === 0) {
      setNodes(applyAutoLayout(nextNodes, nextEdges));
    }
    setEdges(nextEdges);
    setLayoutVersion((v) => v + 1);
    setSelection({ kind: "edge", id: edge.id });
    setAddingRoute(false);
  };

  const handleNodeClick = useCallback((nodeId: string) => {
    setSelection({ kind: "device", id: nodeId });
  }, []);

  const handleEdgeClick = useCallback((edgeId: string) => {
    setSelection({ kind: "edge", id: edgeId });
  }, []);

  const handleValidationIssueClick = useCallback(
    (issue: ValidationIssue) => {
      // The API currently leaves `path` empty for some diagnostics and embeds
      // e.g. `route[0].from` in the message. Prefer `path` when present, but
      // search both so the UI keeps working after backend paths are filled in.
      const text = `${issue.path} ${issue.message}`;

      const routeIndex = indexedPath(text, "routes");
      if (routeIndex !== null) {
        const edge = edges[routeIndex];
        if (edge) {
          setSelection({ kind: "edge", id: edge.id });
          return;
        }
      }

      const deviceIndex = indexedPath(text, "devices");
      if (deviceIndex !== null) {
        const device = currentConfig.devices[deviceIndex];
        if (device) {
          const alias = effectiveName(device);
          const node = nodes.find((n) => {
            const data = n.data as DeviceNodeData;
            return (data.name || data.device) === alias;
          });
          if (node) {
            setSelection({ kind: "device", id: node.id });
            return;
          }
        }
      }

      for (const value of quotedValues(text)) {
        const node = nodes.find((n) => {
          const data = n.data as DeviceNodeData;
          return (data.name || data.device) === value || data.device === value;
        });
        if (node) {
          setSelection({ kind: "device", id: node.id });
          return;
        }
      }

      const matchingRouteIndex = currentConfig.routes.findIndex(
        (route) => text.includes(route.from) && text.includes(route.to),
      );
      if (matchingRouteIndex >= 0) {
        const edge = edges[matchingRouteIndex];
        if (edge) {
          setSelection({ kind: "edge", id: edge.id });
          return;
        }
      }

      if (/\broute\(s\) disabled\b/.test(text)) {
        const firstDisabledRouteIndex = disabledRouteIndices.values().next().value as
          | number
          | undefined;
        const edge =
          firstDisabledRouteIndex === undefined ? undefined : edges[firstDisabledRouteIndex];
        if (edge) {
          setSelection({ kind: "edge", id: edge.id });
        }
      }
    },
    [currentConfig.devices, currentConfig.routes, disabledRouteIndices, edges, nodes],
  );

  const handlePaneClick = useCallback(() => {
    setSelection({ kind: "none" });
  }, []);

  const [layoutVersion, setLayoutVersion] = useState(0);

  const handleLayout = useCallback(() => {
    setNodes((nds) => applyAutoLayout(nds, edges));
    setLayoutVersion((v) => v + 1);
  }, [edges, setNodes]);

  const handleToggleInteractive = useCallback(() => {
    setIsInteractive((v) => !v);
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !addingRoute && addingDevice === null && !e.defaultPrevented)
        setSelection({ kind: "none" });
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [addingRoute, addingDevice]);

  // Keep node/edge .selected in sync with our selection state.
  // Needed when the canvas is locked: React Flow won't update .selected
  // on click because elementsSelectable is false in its store.
  useEffect(() => {
    setNodes((nds) =>
      nds.map((n) => ({
        ...n,
        selected: selection.kind === "device" && n.id === selection.id,
      })),
    );
    setEdges((eds) =>
      eds.map((e) => ({
        ...e,
        selected: selection.kind === "edge" && e.id === selection.id,
      })),
    );
  }, [selection, setNodes, setEdges]);

  // ── Device operations ───────────────────────────────────
  const handleAddDevice = (device: string, channels?: number) => {
    if (!canEdit()) return;
    if (channels !== undefined) {
      setConfig((c) => ({
        ...c,
        virtual_devices: [...c.virtual_devices, { name: device, channels }],
      }));
    }
    const existing = nodes.find((n) => n.data.device === device);
    const node = existing ?? newDeviceNode(device, nodes);
    setShowDisconnected(true);
    setShowMissing(true);
    if (!existing) setNodes([...nodes, node]);
    setAddingDevice(null);
    setLayoutVersion((v) => v + 1);
    setSelection({ kind: "device", id: node.id });
  };

  const handleUpdateDevice = useCallback(
    (id: string, patch: Partial<DeviceConfig>) => {
      if (!canEdit()) return;
      const node = nodes.find((n) => n.id === id);
      if (!node) return;
      const data = node.data as DeviceNodeData;
      const updated = { ...data, ...patch };
      setNodes((nds) => nds.map((n) => (n.id === id ? { ...n, data: updated } : n)));
      // Bind routes to stable node IDs through temporary alias collisions.
      const alias = effectiveName(updated);
      if (alias !== effectiveName(data)) {
        setEdges((eds) =>
          eds.map((e) => {
            if (e.source !== id && e.target !== id) return e;
            const route = e.data as RouteEdgeData;
            return {
              ...e,
              data: {
                ...route,
                from: e.source === id ? alias : route.from,
                to: e.target === id ? alias : route.to,
              },
            };
          }),
        );
      }
    },
    [canEdit, nodes, setNodes, setEdges],
  );

  const handleDeleteDevice = useCallback(
    (id: string) => {
      if (!canEdit()) return;
      setNodes((nds) => nds.filter((n) => n.id !== id));
      setEdges((eds) => eds.filter((e) => e.source !== id && e.target !== id));
      setSelection({ kind: "none" });
    },
    [canEdit, setNodes, setEdges],
  );

  // ── Route operations ────────────────────────────────────
  const handleUpdateRoute = useCallback(
    (id: string, patch: Partial<RouteConfig>) => {
      if (!canEdit()) return;
      setEdges((eds) =>
        eds.map((e) => {
          if (e.id !== id) return e;
          const oldData = e.data as RouteEdgeData;
          const newData: RouteEdgeData = { ...oldData, ...patch };
          return {
            ...e,
            data: newData,
            animated: !newData.mute,
          };
        }),
      );
    },
    [canEdit, setEdges],
  );

  const handleDeleteRoute = useCallback(
    (id: string) => {
      if (!canEdit()) return;
      setEdges((eds) => eds.filter((e) => e.id !== id));
      setSelection({ kind: "none" });
    },
    [canEdit, setEdges],
  );

  // ── Engine ──────────────────────────────────────────────
  const handleEngineChange = useCallback(
    (engine: AudiorouterConfig["engine"]) => {
      if (!canEdit()) return;
      setConfig((c) => ({ ...c, engine }));
    },
    [canEdit],
  );

  // ── Save / Reload ───────────────────────────────────────
  const isLoading = loadState === "loading";
  const hasError = loadState === "error";
  const checking = checkedConfig !== currentConfigFingerprint && !validationFailed;
  const saveDisabled =
    loadState !== "loaded" ||
    checking ||
    validationFailed ||
    allErrors.length > 0 ||
    saveState === "saving" ||
    !isDirty;

  const handleSave = async () => {
    if (saveDisabled) return;
    if (
      configFileChanged &&
      !newFile &&
      !window.confirm("設定ファイルが外部で変更されています。現在の編集内容で上書きしますか？")
    )
      return;
    setSaveState("saving");
    setSaveError("");
    try {
      const res = await api.saveConfig(currentConfig, newFile);
      if (!res.ok) {
        setConfigStatus((status) => ({ ...status, errors: res.errors }));
        setActiveBottomTab("validation");
        setSaveState("idle");
        return;
      }
      setNewFile(false);
      setConfigFileChanged(false);
      setSavedConfigFingerprint(currentConfigFingerprint);
      setSaveState("idle");
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
      setSaveState("error");
    }
  };

  const handleReload = () => {
    if (isDirty) {
      const ok = window.confirm(
        "未保存の変更があります。破棄して設定ファイルを再読み込みしますか？",
      );
      if (!ok) return;
    }
    setLoadState("loading");
    setLoadVersion((v) => v + 1);
  };

  const [canvasLoadingVisible, setCanvasLoadingVisible] = useState(true);
  const canvasLoadingStartedAt = useRef(performance.now());

  useEffect(() => {
    if (isLoading) {
      canvasLoadingStartedAt.current = performance.now();
      setCanvasLoadingVisible(true);
      return;
    }

    const elapsed = performance.now() - canvasLoadingStartedAt.current;
    const delay = Math.max(0, 120 - elapsed);
    const timeout = window.setTimeout(() => setCanvasLoadingVisible(false), delay);
    return () => window.clearTimeout(timeout);
  }, [isLoading]);

  useEffect(() => {
    if (activeBottomTab) {
      setRenderedBottomTab(activeBottomTab);
      return;
    }

    const timeout = window.setTimeout(() => setRenderedBottomTab(null), 200);
    return () => window.clearTimeout(timeout);
  }, [activeBottomTab]);

  const toggleBottomTab = (tab: BottomTab) => {
    setActiveBottomTab((current) => (current === tab ? null : tab));
  };

  const empty = nodes.length === 0;
  const blocked = !canEdit();
  const status = hasError
    ? "読込失敗"
    : isLoading
      ? "読込中"
      : validationFailed
        ? "検証失敗"
        : checking
          ? "検証中"
          : allErrors.length
            ? "エラー"
            : clientWarnings.length
              ? "警告"
              : "検証済み";
  const showOverview =
    selection.kind === "none" ||
    (selection.kind === "device"
      ? !nodes.some((n) => n.id === selection.id)
      : !edges.some((e) => e.id === selection.id));

  return (
    <div className="flex h-full flex-col">
      {/* ── Top bar ────────────────────────────────────── */}
      <header className="app-header flex items-center justify-between border-b border-[var(--color-border)] bg-[var(--color-card)] px-4 py-2.5">
        <div className="header-controls flex items-center gap-4">
          <h1 className="flex shrink-0 items-center gap-1.5">
            <span
              className="block h-5 w-[75px] shrink-0 [&_svg]:h-full [&_svg]:w-full"
              style={DARK_HEADER_LOGO_STYLE}
              dangerouslySetInnerHTML={{ __html: audiorouterLogoSvg }}
            />
            <span className="text-xs font-normal text-[var(--color-muted-foreground)]">
              dashboard
            </span>
          </h1>
          <EngineBar engine={config.engine} onChange={handleEngineChange} readOnly={blocked} />
        </div>

        <div className="header-actions flex items-center gap-2">
          <span role="status" className="text-xs text-ar-gain">
            {isDirty ? "未保存" : newFile ? "新規設定" : ""}
          </span>
          <button
            type="button"
            onClick={handleReload}
            disabled={isLoading || saveState === "saving"}
            className={`flex h-7 w-24 items-center justify-center gap-1.5 rounded-md border text-xs transition ${
              configFileChanged
                ? "animate-pulse border-[var(--color-ar-border)] bg-[color-mix(in_oklch,var(--color-ar-border)_15%,transparent)] font-semibold text-[var(--color-ar-border)] hover:bg-[color-mix(in_oklch,var(--color-ar-border)_25%,transparent)]"
                : "border-[var(--color-border)] text-[var(--color-muted-foreground)] hover:bg-[var(--color-muted)]"
            }`}
            title={
              configFileChanged
                ? "設定ファイルが外部で変更されました — クリックして再読み込み"
                : "設定ファイルから再読み込み"
            }
          >
            <svg
              width="11"
              height="11"
              viewBox="0 0 11 11"
              fill="none"
              className={isLoading ? "animate-spin" : ""}
            >
              <path
                d="M9.5 5.5A4 4 0 1 1 8 2.2"
                stroke="currentColor"
                strokeWidth="1.4"
                strokeLinecap="round"
              />
              <polyline
                points="7,0.5 9.5,2 7.5,4"
                stroke="currentColor"
                strokeWidth="1.4"
                strokeLinecap="round"
                strokeLinejoin="round"
                fill="none"
              />
            </svg>
            <span>再読込</span>
          </button>

          <button
            type="button"
            disabled={saveDisabled}
            onClick={handleSave}
            title={
              allErrors.length > 0 ? "エラーを修正してから保存してください" : "設定ファイルへ保存"
            }
            className="flex h-7 w-24 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition disabled:cursor-not-allowed"
            style={
              saveState === "error" && !saveDisabled
                ? {
                    background: "color-mix(in oklch, var(--color-destructive) 15%, transparent)",
                    color: "var(--color-destructive)",
                    border: "1px solid var(--color-destructive)",
                  }
                : saveDisabled
                  ? {
                      background: "var(--color-muted)",
                      color: "var(--color-muted-foreground)",
                    }
                  : {
                      background: "var(--color-primary)",
                      color: "var(--color-primary-foreground)",
                    }
            }
          >
            {saveState === "saving" ? (
              <svg className="animate-spin" width="11" height="11" viewBox="0 0 11 11" fill="none">
                <circle
                  cx="5.5"
                  cy="5.5"
                  r="4"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeDasharray="12 14"
                  strokeLinecap="round"
                />
              </svg>
            ) : saveState === "error" ? (
              <svg width="11" height="11" viewBox="0 0 11 11" fill="none">
                <line
                  x1="2"
                  y1="2"
                  x2="9"
                  y2="9"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                />
                <line
                  x1="9"
                  y1="2"
                  x2="2"
                  y2="9"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                />
              </svg>
            ) : !isDirty && !newFile && !hasError && !isLoading ? (
              <svg width="11" height="11" viewBox="0 0 11 11" fill="none">
                <polyline
                  points="1.5,5.5 4,8 9.5,2.5"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
              </svg>
            ) : (
              <svg width="11" height="11" viewBox="0 0 11 11" fill="none">
                <path
                  d="M5.5 1.5v6M2.5 5l3 3 3-3"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
                <line
                  x1="1.5"
                  y1="9.5"
                  x2="9.5"
                  y2="9.5"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                />
              </svg>
            )}
            <span>
              {saveState === "saving"
                ? "保存中"
                : saveState === "error" && isDirty
                  ? "再試行"
                  : !isDirty && !newFile && !hasError && !isLoading
                    ? "保存済み"
                    : "保存"}
            </span>
          </button>
        </div>
      </header>

      {configFileChanged && (
        <div role="status" className="notice text-ar-gain">
          設定ファイルが外部で変更されました。再読込で最新の設定を確認できます。
        </div>
      )}
      {saveError && (
        <div role="alert" className="notice text-destructive">
          保存できませんでした。{saveError}
        </div>
      )}
      {validationFailed && (
        <div role="alert" className="notice text-destructive">
          設定を検証できませんでした。
          <button className="underline" onClick={() => setSseDeviceVersion((v) => v + 1)}>
            再試行
          </button>
        </div>
      )}
      {addingDevice !== null && (
        <DeviceForm
          config={currentConfig}
          availableDevices={availableDevices}
          initialDevice={addingDevice}
          supportsVirtual={supportsVirtual}
          onClose={() => setAddingDevice(null)}
          onAdd={handleAddDevice}
          onRemove={(index) => {
            if (!canEdit()) return false;
            const name = config.virtual_devices[index].name;
            const ids = new Set(nodes.filter((n) => n.data.device === name).map((n) => n.id));
            const remaining = edges.filter((e) => !ids.has(e.source) && !ids.has(e.target));
            const count = edges.length - remaining.length;
            if (
              ids.size &&
              !window.confirm(
                "「" +
                  name +
                  "」のデバイス設定 " +
                  ids.size +
                  " 件と関連ルート " +
                  count +
                  " 件も削除しますか？",
              )
            )
              return false;
            setNodes(nodes.filter((n) => !ids.has(n.id)));
            setEdges(remaining);
            setSelection({ kind: "none" });
            setConfig((c) => ({
              ...c,
              virtual_devices: c.virtual_devices.filter((_, i) => i !== index),
            }));
            return true;
          }}
        />
      )}
      {addingRoute && (
        <RouteForm
          config={currentConfig}
          hardware={availableDevices}
          onCreate={handleCreateRoute}
          onClose={() => setAddingRoute(false)}
        />
      )}
      <div className="workspace flex flex-1 overflow-hidden">
        <main className="relative flex min-w-0 flex-1 flex-col">
          {!hasError && !isLoading && (
            <div className="canvas-tools flex flex-wrap items-center gap-2 border-b border-border bg-card px-3 py-2 text-xs">
              {!empty && (
                <button
                  className="primary-action h-8 px-3"
                  disabled={blocked}
                  onClick={() => setAddingRoute(true)}
                >
                  ルート追加
                </button>
              )}
              <button
                className="h-8 rounded-md border border-border px-3 hover:bg-muted disabled:opacity-50"
                disabled={blocked}
                onClick={() => setAddingDevice("")}
              >
                デバイス追加
              </button>
              {!empty && (
                <div className="ml-auto flex gap-3">
                  <FilterCheckbox
                    checked={showDisconnected}
                    onChange={() => setShowDisconnected((v) => !v)}
                    label="未使用"
                    count={disconnectedCount}
                  />
                  <FilterCheckbox
                    checked={showMissing}
                    onChange={() => setShowMissing((v) => !v)}
                    label="未検出"
                    count={missingCount}
                  />
                </div>
              )}
            </div>
          )}
          <div className="relative min-h-0 flex-1">
            {empty && !isLoading && !hasError ? (
              <div className="first-route">
                <RouteForm
                  config={currentConfig}
                  hardware={availableDevices}
                  onCreate={handleCreateRoute}
                />
              </div>
            ) : hasError ? (
              <CanvasError error={loadError} onRetry={handleReload} />
            ) : (
              <FlowCanvas
                nodes={filteredNodes}
                edges={filteredEdges}
                onNodesChange={handleNodesChange}
                onEdgesChange={handleEdgesChange}
                onConnect={handleConnect}
                onNodeClick={handleNodeClick}
                onEdgeClick={handleEdgeClick}
                onPaneClick={handlePaneClick}
                onLayout={handleLayout}
                layoutVersion={layoutVersion}
                isInteractive={!blocked && !addingRoute && addingDevice === null}
                onToggleInteractive={handleToggleInteractive}
                onUpdateRoute={handleUpdateRoute}
              />
            )}
            <CanvasLoading visible={canvasLoadingVisible} />
            {!empty && !filteredNodes.length && !isLoading && !hasError && (
              <div className="absolute inset-0 m-auto h-fit w-fit text-center text-sm text-muted-foreground">
                <p>すべてのデバイスが非表示です</p>
                <button
                  className="mt-3 text-ar-route underline"
                  onClick={() => {
                    setShowDisconnected(true);
                    setShowMissing(true);
                  }}
                >
                  すべて表示
                </button>
              </div>
            )}
          </div>
        </main>

        {!hasError && (
          <aside
            className="inspector w-80 shrink-0 overflow-y-auto border-l border-border bg-card"
            key={showOverview ? "overview" : selection.id}
          >
            {!showOverview && (
              <button
                className="mx-4 mt-3 rounded text-xs text-ar-route hover:underline"
                onClick={handlePaneClick}
              >
                一覧に戻る
              </button>
            )}
            <SidePanel
              selection={showOverview ? { kind: "none" } : selection}
              onSelect={setSelection}
              nodes={resolvedNodes}
              edges={resolvedEdges}
              onUpdateDevice={handleUpdateDevice}
              onUpdateRoute={handleUpdateRoute}
              onDeleteDevice={handleDeleteDevice}
              onDeleteRoute={handleDeleteRoute}
              onAddDevice={setAddingDevice}
              virtualDevices={config.virtual_devices}
              availableDevices={availableDevices}
              readOnly={!isInteractive}
              loading={isLoading}
            />
          </aside>
        )}
      </div>

      {/* ── Bottom panel: IDE-like tabs for validation + TOML ─────────── */}
      <section
        className={`shrink-0 overflow-hidden border-t border-[var(--color-border)] bg-[var(--color-card)] transition-[height] duration-200 ease-out ${
          activeBottomTab ? "h-64 max-h-[40dvh]" : "h-9"
        }`}
      >
        <div className="flex h-full flex-col">
          <div
            className={`flex h-9 shrink-0 items-end bg-[var(--color-muted)]/35 px-3 ${
              activeBottomTab ? "border-b border-[var(--color-border)]" : ""
            }`}
          >
            <BottomTabButton
              active={activeBottomTab === "validation"}
              statusLabel={status}
              statusTone={
                hasError || validationFailed || allErrors.length
                  ? "error"
                  : clientWarnings.length
                    ? "warning"
                    : "ok"
              }
              pending={!hasError && (checking || isLoading)}
              badge={
                checking || hasError || validationFailed
                  ? undefined
                  : allErrors.length || clientWarnings.length
              }
              tone={allErrors.length > 0 ? "error" : clientWarnings.length > 0 ? "warning" : "ok"}
              onClick={() => toggleBottomTab("validation")}
            />
            <BottomTabButton
              active={activeBottomTab === "toml"}
              label="config.toml"
              onClick={() => toggleBottomTab("toml")}
            />
            <BottomTabButton
              active={activeBottomTab === "log"}
              label="ログ"
              badge={logLines.length > 0 ? logLines.length : undefined}
              tone="ok"
              onClick={() => toggleBottomTab("log")}
            />
            {!hasError && configPath && (
              <code
                className="mx-3 hidden min-w-0 flex-1 truncate self-center text-right text-[11px] text-muted-foreground sm:block"
                title={configPath}
              >
                {configPath}
              </code>
            )}
          </div>
          {renderedBottomTab && (
            <div
              className={`min-h-0 flex-1 overflow-y-auto p-3 transition-all duration-200 ease-out ${
                activeBottomTab ? "translate-y-0 opacity-100" : "translate-y-1 opacity-0"
              }`}
            >
              {renderedBottomTab !== "log" &&
              (isLoading ||
                hasError ||
                (renderedBottomTab === "validation" && (validationFailed || checking))) ? (
                <p className="text-sm text-muted-foreground">{status}</p>
              ) : renderedBottomTab === "validation" ? (
                <ValidationPanel
                  errors={allErrors}
                  warnings={clientWarnings}
                  onIssueClick={handleValidationIssueClick}
                />
              ) : renderedBottomTab === "toml" ? (
                <TomlPreview toml={tomlPreview} />
              ) : (
                <LogPanel lines={logLines} />
              )}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}

/**
 * IDE-like bottom panel tab.
 */
function BottomTabButton({
  active,
  label,
  statusLabel,
  statusTone,
  pending,
  badge,
  tone,
  onClick,
}: {
  active: boolean;
  label?: string;
  statusLabel?: string;
  statusTone?: "ok" | "warning" | "error";
  pending?: boolean;
  badge?: number;
  tone?: "ok" | "warning" | "error";
  onClick: () => void;
}) {
  const statusColor =
    statusTone === "error"
      ? "var(--color-destructive)"
      : statusTone === "warning"
        ? "var(--color-ar-gain)"
        : "var(--color-ar-in)";
  const badgeColor =
    tone === "error"
      ? "var(--color-destructive)"
      : tone === "warning"
        ? "var(--color-ar-gain)"
        : "var(--color-ar-in)";

  return (
    <button
      type="button"
      onClick={onClick}
      aria-expanded={active}
      className="relative -mb-px flex h-9 min-w-0 flex-1 sm:w-28 sm:flex-none items-center justify-center gap-2 border-x border-t px-3 text-xs font-medium transition"
      style={
        active
          ? {
              borderColor: "var(--color-border)",
              borderBottomColor: "var(--color-card)",
              background: "var(--color-card)",
              color: "var(--color-foreground)",
            }
          : {
              borderColor: "transparent",
              background: "transparent",
              color: "var(--color-muted-foreground)",
            }
      }
    >
      {label && <span>{label}</span>}
      {statusLabel && (
        <span
          className="flex shrink-0 items-center gap-1 text-xs transition-colors duration-200"
          style={{ color: pending ? "var(--color-muted-foreground)" : statusColor }}
        >
          <span
            className="h-1.5 w-1.5 rounded-full transition-colors duration-200"
            style={{ background: pending ? "var(--color-muted-foreground)" : statusColor }}
          />
          <span className="truncate transition-colors duration-200">{statusLabel}</span>
        </span>
      )}
      {!!badge && (
        <span
          className="min-w-4 rounded-full px-1.5 py-0.5 text-center font-mono text-[10px] leading-none transition-colors duration-200"
          style={{
            background:
              badge > 0 ? `color-mix(in oklch, ${badgeColor} 18%, transparent)` : "transparent",
            color: badge > 0 ? badgeColor : "transparent",
          }}
          aria-hidden={badge <= 0}
        >
          {badge > 0 ? badge : 0}
        </span>
      )}
    </button>
  );
}

/**
 * Toggle button for device visibility (mirrors tui.rs 'h'/'H' keys).
 * Shows a badge with the count of hidden devices.
 */
function FilterCheckbox({
  checked,
  onChange,
  label,
  count,
}: {
  checked: boolean;
  onChange: () => void;
  label: string;
  count: number;
}) {
  return (
    <label className="flex cursor-pointer items-center gap-2 select-none">
      <input
        type="checkbox"
        checked={checked}
        onChange={onChange}
        className="h-3.5 w-3.5 cursor-pointer rounded"
      />
      <span className="text-xs font-medium" style={{ color: "var(--color-foreground)" }}>
        {label}
      </span>
      <span
        className="rounded-full px-1.5 py-0.5 text-[10px] font-bold leading-none"
        style={{
          background: count > 0 ? "var(--color-secondary)" : "var(--color-muted)",
          color: count > 0 ? "var(--color-secondary-foreground)" : "var(--color-muted-foreground)",
        }}
      >
        {count}
      </span>
    </label>
  );
}

/**
 * Animated audio equalizer loading indicator for the canvas area.
 * Uses the app's semantic palette (cyan = border/in-out activity).
 */
function CanvasLoading({ visible }: { visible: boolean }) {
  const bars = [0, 1, 2, 3, 4];
  const delays = ["0ms", "120ms", "240ms", "180ms", "60ms"];
  return (
    <div
      aria-hidden={!visible}
      className={`absolute inset-0 z-20 flex h-full w-full flex-col items-center justify-center gap-4 bg-[var(--color-background)]/95 transition-opacity duration-500 ease-out ${
        visible ? "opacity-100" : "pointer-events-none opacity-0"
      }`}
    >
      <div
        className={`flex items-end gap-1.5 transition-all duration-500 ease-out ${
          visible ? "translate-y-0 scale-100 opacity-100" : "translate-y-1 scale-95 opacity-0"
        }`}
        style={{ height: "32px" }}
      >
        {bars.map((i) => (
          <div
            key={i}
            style={{
              width: "3px",
              height: "100%",
              background: "var(--color-ar-border)",
              borderRadius: "1.5px",
              transformOrigin: "bottom",
              animation: "ar-eq-bar 0.8s ease-in-out infinite",
              animationDelay: delays[i],
            }}
          />
        ))}
      </div>
      <span
        className={`text-xs text-[var(--color-muted-foreground)] transition-all duration-500 ease-out ${
          visible ? "translate-y-0 opacity-100" : "translate-y-1 opacity-0"
        }`}
      >
        設定ファイルを読み込んでいます…
      </span>
    </div>
  );
}

/**
 * Inline error display for the canvas area when config loading fails.
 */
function CanvasError({ error, onRetry }: { error: string; onRetry: () => void }) {
  return (
    <div
      role="alert"
      className="flex h-full w-full flex-col items-center justify-center gap-3 overflow-auto p-4 text-center"
    >
      <p className="font-mono text-sm" style={{ color: "var(--color-destructive)" }}>
        読み込みエラー
      </p>
      <p className="max-w-md whitespace-pre-wrap break-all font-mono text-xs text-[var(--color-muted-foreground)]">
        {error}
      </p>
      <button
        type="button"
        onClick={onRetry}
        className="rounded-md bg-[var(--color-primary)] px-4 py-2 text-sm text-[var(--color-primary-foreground)] transition hover:opacity-90"
      >
        再読み込み
      </button>
    </div>
  );
}
