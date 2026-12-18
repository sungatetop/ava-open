// SkillHub 远端技能详情弹窗内容：元信息 / 统计 / 安全报告 / 概述与安装入口。
// 从 PluginCenterView 抽出（P1-2 文件规模治理），纯展示组件。
import { Download, ExternalLink, Plus, ShieldCheck, Star } from "lucide-react";
import { Markdown } from "../common/Markdown";
import { Tooltip } from "../common/Tooltip";
import type { SkillHubDetail, SkillHubSecurityReport } from "../../types/skill";
import { VER_BADGE, formatHubCount, tileStyle } from "./pluginCenterUi";

export function HubDetailBody({
  detail,
  installed,
  installing,
  onInstall,
}: {
  detail: SkillHubDetail;
  installed: boolean;
  installing: boolean;
  onInstall: () => void;
}) {
  const allReports: Array<{ key: "keen" | "sanbu"; label: string; report?: SkillHubSecurityReport | null }> = [
    { key: "keen", label: "科恩实验室", report: detail.securityReports?.keen },
    { key: "sanbu", label: "云鼎实验室", report: detail.securityReports?.sanbu },
  ];
  const reports = allReports.filter((r) => r.report?.statusText);
  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start gap-3">
        <div
          className="flex h-11 w-11 shrink-0 items-center justify-center rounded-sm"
          style={tileStyle(detail.source === "enterprise" ? "muted" : "cyan")}
        >
          {detail.iconUrl ? (
            <img src={detail.iconUrl} alt="" className="h-7 w-7 rounded-sm object-contain" />
          ) : (
            <Download size={20} />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-15 font-semibold text-[var(--color-text-primary)]">{detail.displayName}</span>
            {detail.version && <span className={VER_BADGE}>v{detail.version}</span>}
            {detail.verified && (
              <span className="flex items-center gap-0.5 text-11 font-semibold text-[var(--tone-green)]">
                <ShieldCheck size={13} /> 已认证
              </span>
            )}
            <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("violet")}>
              {detail.source === "enterprise" ? "企业源" : "社区"}
            </span>
          </div>
          <div className="mt-0.5 truncate font-mono text-11 text-[var(--color-text-quaternary)]">
            {detail.namespace?.canonicalName || `@${detail.slug}`}
          </div>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-12 font-medium tabular-nums text-[var(--color-text-tertiary)]">
        <span className="flex items-center gap-1">
          <Download size={13} /> {formatHubCount(detail.downloads)}
        </span>
        <span className="flex items-center gap-1">
          <Star size={13} /> {formatHubCount(detail.stars)}
        </span>
        <span>安装 {formatHubCount(detail.installs)}</span>
        {detail.owner && <span>作者 {detail.owner}</span>}
        {detail.publisherName && <span>发布 {detail.publisherName}</span>}
        {detail.category && (
          <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("cyan")}>
            {detail.category}
          </span>
        )}
      </div>

      {reports.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 rounded-md bg-[var(--color-bg-active)] px-3 py-2 text-11">
          <span className="font-semibold text-[var(--color-text-secondary)]">安全扫描</span>
          {reports.map(({ key, label, report }) => (
            <Tooltip key={key} content={report?.statusText} variant="multiline" side="top">
              <a
                href={report?.reportUrl || "#"}
                target="_blank"
                rel="noreferrer"
                className="flex items-center gap-1 font-medium"
                style={{ color: report?.status === "benign" ? "var(--tone-green)" : "var(--tone-amber)" }}
              >
                <ShieldCheck size={12} /> {label} · {report?.statusText}
                {report?.reportUrl && <ExternalLink size={11} />}
              </a>
            </Tooltip>
          ))}
        </div>
      )}

      <p className="whitespace-pre-wrap text-13 leading-relaxed text-[var(--color-text-secondary)]">
        {detail.summary || "（无描述）"}
      </p>
      {detail.overviewMd && <Markdown content={detail.overviewMd} />}

      <div className="flex items-center justify-between border-t border-[var(--color-border-subtle)] pt-3">
        <a
          href={detail.hubUrl}
          target="_blank"
          rel="noreferrer"
          className="flex items-center gap-1 text-12 text-[var(--color-accent)] hover:underline"
        >
          上游主页 <ExternalLink size={12} />
        </a>
        {installed ? (
          <span className="text-12 font-semibold text-[var(--tone-green)]">已安装</span>
        ) : (
          <button className="btn btn-primary" disabled={installing} onClick={onInstall}>
            <Plus size={14} /> {installing ? "安装中…" : "安装"}
          </button>
        )}
      </div>
    </div>
  );
}
