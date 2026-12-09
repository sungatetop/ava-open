import { creativeApi, CreativeTask, CreativeDefaults } from "../api/creative";
import { CreativeCanvasConfig, CreativeNode } from "../types/creativeCanvas";
import { getSupportedTaskTypes } from "./nodeModelFilter";
import { useCreativeStore } from "../store/creativeStore";

/**
 * 创作画布执行引擎
 *
 * 基于节点 + 边（有向图）拓扑排序执行：
 * 1. 输入节点提供内容/文件路径
 * 2. 生成节点从上游连接解析输入，调用 creativeApi.submitTask 提交任务
 * 3. 轮询任务直到完成，将结果（文件路径/URL）写回节点
 */

export interface ExecutionCallbacks {
  onNodeStatus: (nodeId: string, status: "idle" | "running" | "completed" | "error", progress?: number, result?: string) => void;
  onError: (message: string) => void;
  onDone: () => void;
}

type NodeResult = { type: string; value: string };

/** 从节点解析其输出（用于上游连接） */
function resolveNodeOutput(node: CreativeNode): NodeResult | null {
  if (node.result) {
    // 根据节点类型推断输出类型
    const type = outputTypeFor(node.type);
    return { type, value: node.result };
  }
  if (node.type === "text_input") return { type: "text", value: node.data.content || "" };
  if (node.type === "image_input" && node.data.filePath) return { type: "image", value: node.data.filePath };
  if (node.type === "audio_input" && node.data.filePath) return { type: "audio", value: node.data.filePath };
  if (node.type === "video_input" && node.data.filePath) return { type: "video", value: node.data.filePath };
  return null;
}

function outputTypeFor(nodeType: string): string {
  if (nodeType.includes("image")) return "image";
  if (nodeType.includes("video")) return "video";
  if (nodeType.includes("audio") || nodeType === "text_to_speech") return "audio";
  if (nodeType.includes("speech_to_text") || nodeType === "text_process") return "text";
  return "any";
}

/** 拓扑排序：返回节点执行顺序 */
function topoSort(canvas: CreativeCanvasConfig): CreativeNode[] {
  const nodes = canvas.nodes;
  const edges = canvas.edges;
  const indegree = new Map<string, number>();
  const adj = new Map<string, string[]>();
  nodes.forEach((n) => { indegree.set(n.id, 0); adj.set(n.id, []); });
  edges.forEach((e) => {
    if (adj.has(e.source) && indegree.has(e.target)) {
      adj.get(e.source)!.push(e.target);
      indegree.set(e.target, (indegree.get(e.target) || 0) + 1);
    }
  });
  const queue = nodes.filter((n) => (indegree.get(n.id) || 0) === 0).map((n) => n.id);
  const order: string[] = [];
  while (queue.length) {
    const id = queue.shift()!;
    order.push(id);
    (adj.get(id) || []).forEach((t) => {
      indegree.set(t, (indegree.get(t) || 0) - 1);
      if (indegree.get(t) === 0) queue.push(t);
    });
  }
  const orderSet = new Set(order);
  return nodes.filter((n) => orderSet.has(n.id)).concat(nodes.filter((n) => !orderSet.has(n.id)));
}

/** 获取某节点的所有输入（从上游连接解析） */
function resolveInputs(canvas: CreativeCanvasConfig, node: CreativeNode): Record<string, string> {
  const inputs: Record<string, string> = {};
  const incoming = canvas.edges.filter((e) => e.target === node.id);
  incoming.forEach((e) => {
    const src = canvas.nodes.find((n) => n.id === e.source);
    if (!src) return;
    const out = resolveNodeOutput(src);
    if (out) {
      const handle = e.targetHandle || "content";
      inputs[handle] = out.value;
    }
  });
  return inputs;
}

/** 执行单个生成节点（提交任务并轮询） */
async function runGenerationNode(
  node: CreativeNode,
  inputs: Record<string, string>,
  cb: ExecutionCallbacks
): Promise<string> {
  const config = node.data.config || {};
  const taskTypes = getSupportedTaskTypes(node.type);
  const taskType = taskTypes[0];
  if (!taskType) throw new Error(`${node.type} 无对应创作任务类型`);

  const params: Record<string, unknown> = {};

  // text_process：纯文本 LLM 操作，不走第三方生成 provider，无需模型选择
  if (node.type === "text_process") {
    const text = inputs.text || config.text || "";
    if (!text) throw new Error("文本处理节点缺少输入文本，请连接输入文本节点");
    // 后端 CreativeParams.prompt 为必填字段，text_process 将待处理文本同时写入 prompt 与 text。
    params.prompt = text;
    params.text = text;
    if (config.operation) params.operation = config.operation;
    const res = await creativeApi.submitTask("", taskType, params);
    return pollTask(node.id, res.task_id, cb);
  }

  // 解析供应商/模型：节点配置优先，未指定则回退到任务类型默认配置
  let provider = config.provider;
  let model = config.model;
  if (!provider || !model) {
    const defaults: CreativeDefaults = useCreativeStore.getState().taskDefaults;
    const def = taskType ? defaults[taskType] : undefined;
    if (!provider && def?.provider) provider = def.provider;
    if (!model && def?.model) model = def.model;
  }
  if (!provider) throw new Error("未选择供应商");
  if (!model) throw new Error("未选择模型");

  if (config.prompt) params.prompt = config.prompt;

  // 从上游连接解析输入文件
  if (inputs.image) params.image_path = inputs.image;
  if (inputs.audio) params.audio_path = inputs.audio;
  if (inputs.video) params.video_path = inputs.video;
  if (inputs.instruction && !params.prompt) params.prompt = inputs.instruction;
  if (config.size) params.aspect_ratio = config.size;
  if (config.duration) params.duration = Number(config.duration);
  params.model = model;

  const res = await creativeApi.submitTask(provider, taskType, params);
  return pollTask(node.id, res.task_id, cb);
}

/** 轮询任务直到完成，返回结果。text_process 结果取 result_text，其余取文件路径/URL */
async function pollTask(nodeId: string, taskId: string, cb: ExecutionCallbacks): Promise<string> {
  const maxWait = 300_000; // 5 分钟
  const started = Date.now();
  while (Date.now() - started < maxWait) {
    await sleep(2000);
    let task: CreativeTask;
    try {
      task = await creativeApi.getTask(taskId);
    } catch {
      continue;
    }
    cb.onNodeStatus(nodeId, "running", task.progress);
    const st = task.status;
    if ("status" in st && st.status === "completed") {
      const result = task.result_text || task.local_path || task.result_url || "";
      return result;
    }
    if ("status" in st && st.status === "failed") {
      throw new Error(`任务失败: ${"failed" in st ? st.failed : ""}`);
    }
  }
  throw new Error("任务执行超时");
}

function sleep(ms: number) {
  return new Promise((r) => setTimeout(r, ms));
}

/** 主入口：执行整个画布 */
export async function executeCanvas(canvas: CreativeCanvasConfig, cb: ExecutionCallbacks): Promise<void> {
  const order = topoSort(canvas);
  try {
    for (const node of order) {
      // 输入节点：仅标记完成（若已有值）
      const isInput = ["text_input", "image_input", "audio_input", "video_input"].includes(node.type);
      const isOutput = ["file_output", "image_preview", "video_preview", "audio_preview"].includes(node.type);
      const isGen = !isInput && !isOutput;

      if (isInput) {
        const out = resolveNodeOutput(node);
        if (out) {
          cb.onNodeStatus(node.id, "completed", 100, out.value);
        } else {
          cb.onNodeStatus(node.id, "completed", 100);
        }
        continue;
      }

      if (isGen) {
        cb.onNodeStatus(node.id, "running", 5);
        const inputs = resolveInputs(canvas, node);
        const result = await runGenerationNode(node, inputs, cb);
        cb.onNodeStatus(node.id, "completed", 100, result);
        continue;
      }

      // 输出/预览节点：从上游获取结果
      const inputs = resolveInputs(canvas, node);
      const upstream = Object.values(inputs)[0];
      if (upstream) {
        cb.onNodeStatus(node.id, "completed", 100, upstream);
      } else {
        cb.onNodeStatus(node.id, "completed", 100);
      }
    }
    cb.onDone();
  } catch (err) {
    // 标记当前运行节点失败
    cb.onError(err instanceof Error ? err.message : String(err));
  }
}
