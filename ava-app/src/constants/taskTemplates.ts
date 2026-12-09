// 预设自动化任务模板：用户可快速从模板开始创建。
// 每个模板对应一种调度形态（daily/weekly/interval），选择后预填创建表单。
import type { SessionMode } from "../types/task";
import dreamPrompt from "./dream-task-prompt.md?raw";

export interface TaskTemplate {
  id: string;
  name: string;
  description: string;
  cron: string;
  prompt: string;
  /** 模板分类标签（用于 UI 分组展示）。 */
  category: string;
  /** 会话模式（缺省 independent）；Dream 模板为 single（绑定持久会话跨轮复用）。 */
  session_mode?: SessionMode;
}

export const TASK_TEMPLATES: TaskTemplate[] = [
  {
    id: "daily-report",
    name: "每日工作日报",
    description: "每天定时汇总当日工作进展，生成结构化日报",
    cron: "0 30 18 * * *",
    category: "汇报",
    prompt:
      "请根据当前工作目录中的变更与进度，生成一份今日工作日报。日报需包含：今日完成事项、遇到的问题与解决方案、明日计划。请先查看 git 提交记录与工作目录中的相关文档，确保内容真实准确。",
  },
  {
    id: "weekly-report",
    name: "每周周报",
    description: "每周五定时汇总本周工作，生成周报",
    cron: "0 30 17 * * 5",
    category: "汇报",
    prompt:
      "请汇总本周的工作进展，生成一份周报。周报需包含：本周完成的核心事项、关键成果、风险与阻塞、下周计划。请结合 git 提交记录与工作目录中的文档，确保内容真实准确。",
  },
  {
    id: "daily-news",
    name: "每日行业资讯摘要",
    description: "每天定时搜索并整理行业最新动态与资讯",
    cron: "0 0 8 * * *",
    category: "资讯",
    prompt:
      "请搜索并整理今日行业最新动态，生成一份资讯摘要。摘要需按主题分类，每个主题包含：核心事件、影响分析、相关链接。请注明信息来源。",
  },
  {
    id: "code-review",
    name: "每日代码审查",
    description: "每天定时审查未合并的分支与代码变更",
    cron: "0 0 9 * * *",
    category: "开发",
    prompt:
      "请审查当前工作目录中未合并的代码变更。先查看 git 状态与未合并分支，重点检查：潜在 bug、安全隐患、代码风格一致性、缺少的测试。输出审查报告并给出修改建议。",
  },
  {
    id: "project-status",
    name: "项目进度同步",
    description: "每周定时检查项目进度并更新任务状态",
    cron: "0 0 10 * * 1",
    category: "开发",
    prompt:
      "请检查当前项目的整体进度。查看待办清单、git 提交记录与最近改动，整理项目当前状态：已完成、进行中、待办事项，以及可能的风险点。输出进度同步报告。",
  },
  {
    id: "todo-scan",
    name: "待办清单整理",
    description: "每天定时扫描并整理待办清单",
    cron: "0 0 8 * * *",
    category: "效率",
    prompt:
      "请扫描当前工作目录中的待办清单与任务记录，整理出：今日应优先处理的事项、过期未完成的事项、需要提醒的事项。输出整理后的待办清单。",
  },
  {
    id: "dependency-audit",
    name: "依赖安全检查",
    description: "每周定时检查项目依赖的安全漏洞",
    cron: "0 0 9 * * 2",
    category: "安全",
    prompt:
      "请检查当前项目的依赖是否安全。查看项目依赖清单，识别存在已知安全漏洞的依赖，并给出升级建议与风险说明。输出安全检查报告。",
  },
  {
    id: "doc-sync",
    name: "文档同步检查",
    description: "每周定时检查文档与代码的一致性",
    cron: "0 0 11 * * 4",
    category: "文档",
    prompt:
      "请检查当前项目的文档与代码实现是否一致。对比文档描述的接口、配置与行为，找出过期或错误的文档内容，并给出修正建议。输出文档同步报告。",
  },
  {
    // Dream 模式（设计文档：ava/docs/design/ava-dream-mode-design.md 附录 A）。
    // 提示词正文独立维护于 dream-task-prompt.md（?raw 导入），与附录 A 保持同源；
    // 调度与会话模式参考既有 Dream 任务实测配置：*/10h + 单会话。
    id: "dream",
    name: "Dream 梦境模式",
    description: "空闲时段自主梳理台账、反思纠错、探索议程、沉淀技能与记忆",
    cron: "*/10h",
    category: "自主",
    session_mode: "single",
    prompt: dreamPrompt,
  },
];
