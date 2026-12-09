import React, { useCallback, useMemo, useRef, useState } from "react";
import {
  ReactFlow,
  Controls,
  Background,
  addEdge,
  useNodesState,
  useEdgesState,
  ReactFlowProvider,
  type OnConnect,
  type Edge,
  type NodeChange,
  type Connection,
} from "reactflow";
import "reactflow/dist/style.css";
import { Play, Save, X, Palette, ChevronDown, Plus, Square, Settings } from "lucide-react";
import { CreativeCanvasConfig, CreativeNodeType, CreativeNode, NodeData } from "../../types/creativeCanvas";
import { useCreativeStore } from "../../store/creativeStore";
import { useToastStore } from "../../store/toastStore";
import { NodePalette } from "./NodePalette";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";
import { creativeNodeTypes } from "./nodes";
import { executeCanvas } from "../../utils/canvasExecutor";
import { NODE_TYPE_METADATA } from "../../types/creativeCanvas";

interface CreativeCanvasEditorProps {
  canvas: CreativeCanvasConfig | null;
  savedCanvases: CreativeCanvasConfig[];
  onSelectCanvas: (canvasId: string) => void;
  onCreateCanvas: (name: string) => void;
  onCloseCanvas: () => void;
}

function EditorInner({
  canvas,
  savedCanvases,
  onSelectCanvas,
  onCreateCanvas,
  onCloseCanvas,
}: CreativeCanvasEditorProps) {
  const {
    addNode,
    removeNode,
    updateNodeStatus,
    startExecution,
    stopExecution,
    isExecuting,
    selectedNodeId,
    setSelectedNode,
    saveCurrentCanvas,
    deleteSavedCanvas,
  } = useCreativeStore();
  const { addToast } = useToastStore();

  const [showProjectMenu, setShowProjectMenu] = useState(false);
  const [showCreateModal, setShowCreateModal] = useState(false);
  const [newCanvasName, setNewCanvasName] = useState("");
  const [nodes, setNodes, onNodesChange] = useNodesState<NodeData>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState([]);
  const wrapperRef = useRef<HTMLDivElement>(null);

  // 同步 store 画布 → ReactFlow 状态
  React.useEffect(() => {
    if (!canvas) {
      setNodes([]);
      setEdges([]);
      return;
    }
    setNodes(
      canvas.nodes.map((n) => ({
        id: n.id,
        type: n.type,
        position: n.position,
        data: { ...n.data, status: n.status, progress: n.progress, result: n.result },
      }))
    );
    setEdges(
      canvas.edges.map((e) => ({
        id: e.id,
        source: e.source,
        target: e.target,
        sourceHandle: e.sourceHandle,
        targetHandle: e.targetHandle,
      }))
    );
  }, [canvas?.id, canvas?.nodes, canvas?.edges, setNodes, setEdges]);

  const onConnect: OnConnect = useCallback(
    (conn: Connection) => {
      if (!conn.source || !conn.target) return;
      const edge: Edge = {
        id: `edge-${Date.now()}`,
        source: conn.source,
        target: conn.target,
        sourceHandle: conn.sourceHandle ?? undefined,
        targetHandle: conn.targetHandle ?? undefined,
      };
      setEdges((eds) => addEdge(edge, eds));
      useCreativeStore.getState().addEdge({
        id: edge.id,
        source: edge.source,
        target: edge.target,
        sourceHandle: edge.sourceHandle ?? undefined,
        targetHandle: edge.targetHandle ?? undefined,
      });
    },
    [setEdges]
  );

  const handleNodesChange = useCallback(
    (changes: NodeChange[]) => {
      onNodesChange(changes);
      changes.forEach((change) => {
        if (change.type === "remove") {
          removeNode(change.id);
          setEdges((eds) => eds.filter((e) => e.source !== change.id && e.target !== change.id));
        }
      });
    },
    [onNodesChange, removeNode, setEdges]
  );

  // Delete/Backspace 删除选中节点
  React.useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement;
      if (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable) return;
      if ((e.key === "Delete" || e.key === "Backspace") && nodes.some((n) => n.selected)) {
        e.preventDefault();
        nodes.filter((n) => n.selected).forEach((n) => removeNode(n.id));
        setNodes((nds) => nds.filter((n) => !n.selected));
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [nodes, removeNode, setNodes]);

  const handleAddNode = useCallback(
    (nodeType: CreativeNodeType) => {
      if (!canvas) return;
      const position = { x: 120 + Math.random() * 120, y: 60 + Math.random() * 120 };
      const newNode: CreativeNode = {
        id: `node-${Date.now()}`,
        type: nodeType,
        position,
        data: { title: nodeType, label: NODE_TYPE_METADATA[nodeType].label, nodeType, config: {} },
        status: "idle",
      };
      setNodes((nds) => nds.concat({ id: newNode.id, type: nodeType, position, data: newNode.data }));
      addNode(newNode);
    },
    [canvas, setNodes, addNode]
  );

  const handleExecute = useCallback(async () => {
    if (!canvas || isExecuting) return;
    if (canvas.nodes.length === 0) {
      addToast("warning", "提示", "画布为空，请先添加节点");
      return;
    }
    startExecution();
    try {
      await executeCanvas(canvas, {
        onNodeStatus: (nodeId, status, progress, result) => updateNodeStatus(nodeId, status, progress, result),
        onError: (msg) => addToast("error", "执行失败", msg),
        onDone: () => addToast("success", "执行完成", "所有节点已执行完毕"),
      });
    } finally {
      stopExecution();
    }
  }, [canvas, isExecuting, startExecution, stopExecution, updateNodeStatus, addToast]);

  const selectedNode = useMemo(
    () => (selectedNodeId ? canvas?.nodes.find((n) => n.id === selectedNodeId) : null),
    [selectedNodeId, canvas?.nodes]
  );

  return (
    <div className="h-full flex flex-col">
      {/* Header */}
      <div className="h-12 px-4 flex items-center justify-between shrink-0 border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
        <div className="flex items-center gap-3">
          <Palette size={16} className="text-[var(--color-accent)]" />
          <div className="relative">
            <button
              onClick={() => setShowProjectMenu(!showProjectMenu)}
              className="flex items-center gap-2 px-3 py-1.5 rounded hover:bg-[var(--color-bg-hover)] transition-colors"
            >
              <span className="text-sm font-medium text-[var(--color-text-primary)]">
                {canvas ? canvas.name : "选择项目"}
              </span>
              <ChevronDown size={14} className="text-[var(--color-text-tertiary)]" />
            </button>
            <PopoverPanel
              open={showProjectMenu}
              dir="down"
              className="absolute top-full left-0 mt-2 w-72 p-1 z-[var(--z-dropdown)] rounded-lg bg-[var(--color-bg-panel)] shadow-[var(--shadow-xl)]"
            >
                <div className="max-h-48 overflow-y-auto">
                  {savedCanvases.length === 0 ? (
                    <div className="px-3 py-2 text-xs text-[var(--color-text-tertiary)]">暂无已保存的画布</div>
                  ) : (
                    savedCanvases.map((c) => (
                      <div key={c.id} className="group flex items-center rounded hover:bg-[var(--color-bg-hover)]">
                        <button
                          onClick={() => { onSelectCanvas(c.id); setShowProjectMenu(false); }}
                          className={`flex-1 text-left px-3 py-2 rounded text-sm ${canvas?.id === c.id ? "text-[var(--color-accent)]" : "text-[var(--color-text-primary)]"}`}
                        >
                          <div className="font-medium">{c.name}</div>
                          <div className="text-xs text-[var(--color-text-tertiary)]">{c.nodes.length} 节点</div>
                        </button>
                        <Tooltip content="删除画布" side="top">
                          <button
                            onClick={() => deleteSavedCanvas(c.id)}
                            aria-label="删除画布"
                            className="mr-1 grid h-6 w-6 place-items-center rounded text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
                          >
                            <X size={13} />
                          </button>
                        </Tooltip>
                      </div>
                    ))
                  )}
                </div>
                <div className="my-2 border-t border-[var(--color-border-subtle)]" />
                <button
                  onClick={() => { setShowCreateModal(true); setShowProjectMenu(false); }}
                  className="w-full text-left flex items-center gap-2 px-3 py-2 rounded text-sm text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                >
                  <Plus size={14} /> 新建画布
                </button>
            </PopoverPanel>
          </div>
          {canvas && (
            <span className="text-xs text-[var(--color-text-tertiary)]">
              {canvas.nodes.length} 节点 · {canvas.edges.length} 连接
            </span>
          )}
        </div>

        <div className="flex items-center gap-2">
          {canvas && (
            <>
              <button
                className="flex items-center gap-1.5 px-3 py-1.5 rounded-md text-xs border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                onClick={() => { saveCurrentCanvas(); addToast("success", "已保存", "画布已保存到本地工作空间"); }}
              >
                <Save size={14} /> 保存
              </button>
              <button
                className={`flex items-center gap-1.5 px-3 py-1.5 rounded-md text-xs font-semibold text-[var(--color-text-on-accent)] ${isExecuting ? "bg-[var(--color-error)]" : "bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)]"}`}
                onClick={handleExecute}
              >
                {isExecuting ? <Square size={14} /> : <Play size={14} />}
                {isExecuting ? "停止" : "执行"}
              </button>
            </>
          )}
          <Tooltip content="关闭画布" side="top">
            <button
              onClick={onCloseCanvas}
              aria-label="关闭画布"
              className="grid h-7 w-7 place-items-center rounded text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
            >
              <X size={16} />
            </button>
          </Tooltip>
        </div>
      </div>

      {/* Create Modal */}
      {showCreateModal && (
        <div className="fixed inset-0 bg-[var(--overlay-backdrop)] flex items-center justify-center z-[var(--z-modal)]">
          <div className="rounded-xl p-6 w-96 max-w-[90%] bg-[var(--color-bg-panel)] border border-[var(--color-border-default)]">
            <h3 className="text-lg font-semibold mb-4 text-[var(--color-text-primary)]">新建画布</h3>
            <div className="space-y-4">
              <div>
                <label className="block text-sm font-medium mb-2 text-[var(--color-text-primary)]">画布名称</label>
                <input
                  type="text"
                  value={newCanvasName}
                  onChange={(e) => setNewCanvasName(e.target.value)}
                  placeholder="例如: 产品海报生成"
                  autoFocus
                  className="w-full px-3 py-2 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-input)] text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
                />
              </div>
              <div className="flex gap-2 pt-2">
                <button onClick={() => setShowCreateModal(false)} className="flex-1 px-3 py-2 rounded-md text-xs border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] text-[var(--color-text-primary)]">取消</button>
                <button
                  onClick={() => { onCreateCanvas(newCanvasName.trim()); setNewCanvasName(""); setShowCreateModal(false); setShowProjectMenu(false); }}
                  disabled={!newCanvasName.trim()}
                  className="flex-1 px-3 py-2 rounded-md text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] disabled:opacity-50"
                >
                  创建
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Main Layout: Sidebar + Canvas + Config */}
      <div className="flex-1 flex min-h-0">
        {canvas && (
          <div className="w-14 bg-[var(--color-bg-sidebar)] flex flex-col shrink-0 border-r border-[var(--color-border-default)]">
            <NodePalette onAddNode={handleAddNode} />
          </div>
        )}

        <div className="flex-1 bg-[var(--orch-canvas-bg)] relative overflow-hidden" ref={wrapperRef}>
          {!canvas ? (
            <div className="absolute inset-0 flex items-center justify-center">
              <div className="text-center">
                <Palette size={48} className="mx-auto mb-4 text-[var(--color-text-quaternary)]" />
                <p className="text-sm text-[var(--color-text-tertiary)] mb-2">选择或新建画布开始创作</p>
                <p className="text-xs text-[var(--color-text-quaternary)]">使用左上角项目菜单</p>
              </div>
            </div>
          ) : (
            <ReactFlow
              nodes={nodes}
              edges={edges}
              onNodesChange={handleNodesChange}
              onEdgesChange={onEdgesChange}
              onConnect={onConnect}
              onNodeClick={(_, n) => setSelectedNode(n.id)}
              onPaneClick={() => setSelectedNode(null)}
              nodeTypes={creativeNodeTypes}
              fitView
              deleteKeyCode={null}
              className="bg-[var(--orch-canvas-bg)]"
            >
              <Controls />
              <Background color="var(--color-border-default)" gap={16} size={1} />
            </ReactFlow>
          )}
        </div>

        {/* Right: Config Panel */}
        {canvas && (
          <div className="w-72 bg-[var(--color-bg-panel)] border-l border-[var(--color-border-default)] flex flex-col shrink-0">
            <div className="h-11 px-4 flex items-center gap-2 border-b border-[var(--color-border-default)]">
              <Settings size={14} className="text-[var(--color-text-tertiary)]" />
              <span className="text-xs font-semibold text-[var(--color-text-primary)]">节点配置</span>
            </div>
            <div className="flex-1 overflow-y-auto p-4">
              {!selectedNode ? (
                <p className="text-xs text-[var(--color-text-tertiary)]">点击画布中的节点以查看和编辑配置</p>
              ) : (
                <NodeConfigPanel node={selectedNode} />
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function NodeConfigPanel({ node }: { node: CreativeNode }) {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const meta = NODE_TYPE_METADATA[node.type];
  return (
    <div className="space-y-3">
      <div>
        <div className="text-sm font-semibold text-[var(--color-text-primary)]">{meta.label}</div>
        <div className="text-11 text-[var(--color-text-tertiary)] mt-0.5">{meta.description}</div>
      </div>
      <div className="text-11 text-[var(--color-text-tertiary)]">
        状态:{" "}
        {node.status === "completed" ? <span className="text-[var(--color-success)]">完成</span>
          : node.status === "running" ? <span className="text-[var(--orch-blue)]">运行中</span>
          : node.status === "error" ? <span className="text-[var(--color-error)]">失败</span>
          : "待执行"}
      </div>
      {node.result && (
        <div>
          <div className="text-11 font-medium text-[var(--color-text-secondary)] mb-1">结果</div>
          <a href={node.result} target="_blank" rel="noreferrer" className="text-11 text-[var(--color-accent)] underline break-all">{node.result}</a>
          {node.result.startsWith("http") || node.result.startsWith("data:") ? (
            <img src={node.result} alt="result" className="mt-2 max-h-40 w-full rounded object-contain bg-[var(--color-bg-canvas)]" />
          ) : null}
        </div>
      )}
      <div className="pt-2 border-t border-[var(--color-border-subtle)]">
        <button
          onClick={() => updateNode(node.id, { status: "idle", progress: 0, result: undefined })}
          className="w-full px-3 py-1.5 rounded-md text-xs border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
        >
          重置节点
        </button>
      </div>
    </div>
  );
}

export function CreativeCanvasEditor(props: CreativeCanvasEditorProps) {
  return (
    <ReactFlowProvider>
      <EditorInner {...props} />
    </ReactFlowProvider>
  );
}
