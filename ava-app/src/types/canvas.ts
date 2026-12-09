export type ArtifactType =
  | "code"
  | "diff"
  | "markdown"
  | "html"
  | "image"
  | "react"
  | "pdf"
  | "text"
  | "word"
  | "video"
  | "audio"
  | "file"
  | "browser"
  | "terminal"
  | "review"
  | "chat"
  | "butler_workbench"
  | "agent_team_panel"
  | "group_panel"
  | "work_panel"
  | "creative_canvas"
  | "spreadsheet"
  | "slides";

export interface Artifact {
  id: string;
  title: string;
  type: ArtifactType;
  content: string;
  language?: string;
  filePath?: string;
  directoryPath?: string;
  originalContent?: string;
  modifiedContent?: string;
  /** 文本类文件内容预读失败（文件不存在/读取错误）：内容区展示失败提示而非空/路径文本。 */
  loadFailed?: boolean;
}
