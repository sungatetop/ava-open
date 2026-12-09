// 创作生成家族节点内嵌编辑器数据源：供应商 / 模型（含任务能力）/ 任务类型默认配置。
// 模块级 Promise 缓存（对齐 useNodeOptions）：画布上多个节点共享同一次请求。

import { useEffect, useState } from "react";
import {
  creativeApi,
  type CreativeDefaults,
  type CreativeProviderConfig,
  type ModelEntry,
} from "../../../api/creative";

let providersPromise: Promise<CreativeProviderConfig[]> | null = null;
let defaultsPromise: Promise<CreativeDefaults> | null = null;
const modelsPromises = new Map<string, Promise<ModelEntry[]>>();

function loadProviders(): Promise<CreativeProviderConfig[]> {
  providersPromise ??= creativeApi
    .listProviders()
    .then((res) => (res.providers ?? []).filter((p) => p.enabled))
    .catch(() => []);
  return providersPromise;
}

function loadDefaults(): Promise<CreativeDefaults> {
  defaultsPromise ??= creativeApi
    .getDefaults()
    .then((res) => res.defaults ?? {})
    .catch(() => ({}));
  return defaultsPromise;
}

function loadModels(providerId: string): Promise<ModelEntry[]> {
  let p = modelsPromises.get(providerId);
  if (!p) {
    p = creativeApi
      .listModels(providerId)
      .then((res) => res.models ?? [])
      .catch(() => []);
    modelsPromises.set(providerId, p);
  }
  return p;
}

/** 创作节点选项：全部已启用供应商 + 各供应商全部模型（含 task_abilities）。
 *  按任务类型过滤在调用方渲染期做（纯数组 filter），避免按 (供应商 × 任务) 组合缓存。 */
export function useCreativeOptions() {
  const [providers, setProviders] = useState<CreativeProviderConfig[]>([]);
  const [modelsByProvider, setModelsByProvider] = useState<Record<string, ModelEntry[]>>({});
  const [defaults, setDefaults] = useState<CreativeDefaults>({});

  useEffect(() => {
    let cancelled = false;
    void loadProviders().then((list) => {
      if (cancelled) return;
      setProviders(list);
      for (const p of list) {
        void loadModels(p.id).then((models) => {
          if (!cancelled) setModelsByProvider((prev) => ({ ...prev, [p.id]: models }));
        });
      }
    });
    void loadDefaults().then((d) => !cancelled && setDefaults(d));
    return () => {
      cancelled = true;
    };
  }, []);

  return { providers, modelsByProvider, defaults };
}
