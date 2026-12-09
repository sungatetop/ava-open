// ComfyUI 工作流参数目录共享 hook：编排 Comfy 节点按所选工作流动态生成
// 端口/表单的数据源。清单经模块级 Promise 单飞缓存（多节点共享一次请求），
// 按 workflow 名查找对应条目；未启用 comfy / 实例不可达时降级为 undefined
// （节点回退后端 default_metadata 静态端口）。
import { useEffect, useState } from "react";
import { comfyApi, type ComfyWorkflow, type ComfyWorkflowParam } from "../../../api/comfy";
import type { PortDataType } from "../../../types/orchestration";

/** 参数目录 kind → 编排端口数据类型（连线校验/表单渲染共用映射）。 */
export function comfyParamDataType(kind: string): PortDataType {
  switch (kind) {
    case "image":
      return "image";
    case "video":
    case "audio":
      return "file";
    case "int":
    case "seed":
      return "int";
    case "float":
      return "float";
    case "bool":
      return "boolean";
    default:
      return "string"; // text / enum
  }
}

let cache: Promise<ComfyWorkflow[] | null> | null = null;

/** 工作流清单单飞加载（失败缓存 null，避免反复打 409/错误请求）。 */
function loadWorkflows(): Promise<ComfyWorkflow[] | null> {
  cache ??= comfyApi
    .listWorkflows()
    .then((r) => r.workflows)
    .catch(() => null);
  return cache;
}

/** 按工作流名查参数目录与 size 标志（name 为空/未命中/加载失败 = undefined）。 */
export function useComfyWorkflowParams(name?: string): {
  params: ComfyWorkflowParam[] | undefined;
  hasSize: boolean;
} {
  const [params, setParams] = useState<ComfyWorkflowParam[] | undefined>(undefined);
  const [hasSize, setHasSize] = useState(false);

  useEffect(() => {
    if (!name) {
      setParams(undefined);
      setHasSize(false);
      return;
    }
    let alive = true;
    void loadWorkflows().then((workflows) => {
      if (!alive || !workflows) return;
      const wf = workflows.find((w) => w.name === name);
      setParams(wf?.params);
      setHasSize(wf?.has_size ?? false);
    });
    return () => {
      alive = false;
    };
  }, [name]);

  return { params, hasSize };
}

/** 工作流清单（节点配置表单下拉数据源；加载失败 = null）。 */
export function useComfyWorkflows(): ComfyWorkflow[] | null {
  const [workflows, setWorkflows] = useState<ComfyWorkflow[] | null>(null);
  useEffect(() => {
    let alive = true;
    void loadWorkflows().then((ws) => {
      if (alive) setWorkflows(ws);
    });
    return () => {
      alive = false;
    };
  }, []);
  return workflows;
}
