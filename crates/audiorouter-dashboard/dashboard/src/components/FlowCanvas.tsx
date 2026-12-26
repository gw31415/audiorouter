import {
  ReactFlowProvider,
  type OnConnect,
  useReactFlow,
  useStore,
  useNodesInitialized,
} from "@xyflow/react";
import {
  Background,
  BackgroundVariant,
  ControlButton,
  Controls,
  ReactFlow,
  type Edge,
  type Node,
  type OnEdgesChange,
  type OnNodesChange,
} from "@xyflow/react";
import { useEffect } from "react";
import "@xyflow/react/dist/style.css";
import { DeviceNode } from "./DeviceNode";
import { RouteUpdateProvider, type RouteUpdateFn } from "./route-update-context";
import { RouteEdge } from "./RouteEdge";

const nodeTypes = { device: DeviceNode };
const edgeTypes = { route: RouteEdge };
const proOptions = { hideAttribution: true };

interface Props {
  nodes: Node[];
  edges: Edge[];
  onNodesChange: OnNodesChange;
  onEdgesChange: OnEdgesChange;
  onConnect: OnConnect;
  onNodeClick: (nodeId: string) => void;
  onEdgeClick: (edgeId: string) => void;
  onPaneClick: () => void;
  onLayout: () => void;
  layoutVersion: number;
  isInteractive: boolean;
  onToggleInteractive: () => void;
  onUpdateRoute: RouteUpdateFn;
}

function FlowCanvasInner({
  nodes,
  edges,
  onNodesChange,
  onEdgesChange,
  onConnect,
  onNodeClick,
  onEdgeClick,
  onPaneClick,
  onLayout,
  layoutVersion,
  isInteractive,
  onToggleInteractive,
  onUpdateRoute,
}: Props) {
  const { fitView } = useReactFlow();
  const nodesInitialized = useNodesInitialized();

  const width = useStore((s) => s.width);
  const height = useStore((s) => s.height);
  const padding = width < 540 && height > width * 0.7 ? 0.38 : 0.25;

  // Also refit when the inspector moves below the canvas or the bottom
  // panel changes height. Wait for resize transitions to settle.
  useEffect(() => {
    if (!nodesInitialized || !width || !height) return;
    const timer = window.setTimeout(() => {
      void fitView({ duration: 0, padding, maxZoom: 1.5 });
    }, 60);
    return () => window.clearTimeout(timer);
  }, [nodesInitialized, layoutVersion, fitView, width, height, padding, nodes.length]);

  const handleLayout = () => {
    onLayout();
  };

  return (
    <RouteUpdateProvider value={onUpdateRoute}>
      <div data-locked={!isInteractive || undefined} className="h-full w-full">
        <ReactFlow
          nodes={nodes}
          edges={edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          onNodesChange={onNodesChange}
          onEdgesChange={onEdgesChange}
          onConnect={onConnect}
          onNodeClick={(_, node) => onNodeClick(node.id)}
          onEdgeClick={(_, edge) => onEdgeClick(edge.id)}
          onPaneClick={onPaneClick}
          selectNodesOnDrag={false}
          nodesDraggable={isInteractive}
          nodesConnectable={isInteractive}
          elementsSelectable={true}
          proOptions={proOptions}
          fitView
          fitViewOptions={{ padding, maxZoom: 1.5 }}
          defaultEdgeOptions={{ type: "route" }}
          colorMode="dark"
        >
          <Background
            variant={BackgroundVariant.Dots}
            gap={16}
            size={1}
            color="var(--color-border)"
          />
          <Controls
            showInteractive={false}
            fitViewOptions={{ padding, maxZoom: 1.5, duration: 0 }}
            className="!border-[var(--color-border)] !bg-[var(--color-card)]"
          >
            <ControlButton
              onClick={onToggleInteractive}
              title={isInteractive ? "キャンバスをロック" : "キャンバスのロックを解除"}
            >
              {isInteractive ? <UnlockedIcon /> : <LockedIcon />}
            </ControlButton>
            <ControlButton
              onClick={handleLayout}
              title="ノードを自動整列"
              disabled={!isInteractive}
            >
              <LayoutIcon />
            </ControlButton>
          </Controls>
        </ReactFlow>
      </div>
    </RouteUpdateProvider>
  );
}

export function FlowCanvas(props: Props) {
  return (
    <ReactFlowProvider>
      <FlowCanvasInner {...props} />
    </ReactFlowProvider>
  );
}

function LockedIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg">
      <path
        d="M5.5 7V5a2.5 2.5 0 015 0v2"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
      <rect x="2.5" y="7" width="11" height="8" rx="1.5" />
    </svg>
  );
}

function UnlockedIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg">
      <path
        d="M5.5 7V5a2.5 2.5 0 015 0V2.5"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
      <rect x="2.5" y="7" width="11" height="8" rx="1.5" />
    </svg>
  );
}

function LayoutIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg">
      <rect x="1" y="5" width="5" height="6" rx="1.2" />
      <rect x="10" y="1" width="5" height="5" rx="1.2" />
      <rect x="10" y="10" width="5" height="5" rx="1.2" />
      <line x1="6" y1="8" x2="10" y2="3.5" stroke="currentColor" strokeWidth="1.3" />
      <line x1="6" y1="8" x2="10" y2="12.5" stroke="currentColor" strokeWidth="1.3" />
    </svg>
  );
}
