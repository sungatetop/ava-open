// 编排画布历史栈（undo/redo）：记录 nodes+edges 快照，配合 Ctrl+Z / Ctrl+Shift+Z。
// 快照上限 HISTORY_LIMIT，超出丢弃最旧；push 后清空 redo 分支。

import { useCallback, useRef, useState } from "react";
import type { Edge, Node } from "reactflow";

const HISTORY_LIMIT = 100;

export interface HistorySnapshot {
  nodes: Node[];
  edges: Edge[];
}

export function useHistory(initial: HistorySnapshot) {
  // past：可撤销的历史（倒序，末位为最近）；future：可重做的栈。
  const [past, setPast] = useState<HistorySnapshot[]>([]);
  const [future, setFuture] = useState<HistorySnapshot[]>([]);
  // 当前状态引用（用于 redo 时回填 past）。
  const currentRef = useRef<HistorySnapshot>(initial);

  /** 提交一次新状态（把当前状态压入 past，作为可撤销快照）。 */
  const push = useCallback((state: HistorySnapshot) => {
    setPast((p) => [...p.slice(-(HISTORY_LIMIT - 1)), currentRef.current]);
    currentRef.current = state;
    setFuture([]);
  }, []);

  const canUndo = past.length > 0;
  const canRedo = future.length > 0;

  const undo = useCallback((): HistorySnapshot | null => {
    if (past.length === 0) return null;
    const prev = past[past.length - 1];
    setPast((p) => p.slice(0, -1));
    setFuture((f) => [...f, currentRef.current]);
    currentRef.current = prev;
    return prev;
  }, [past]);

  const redo = useCallback((): HistorySnapshot | null => {
    if (future.length === 0) return null;
    const next = future[future.length - 1];
    setFuture((f) => f.slice(0, -1));
    setPast((p) => [...p, currentRef.current]);
    currentRef.current = next;
    return next;
  }, [future]);

  return { push, undo, redo, canUndo, canRedo };
}
